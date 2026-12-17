//! Lo que pinta sin ser un color uniforme: imágenes, sombreados y texturas.
//!
//! Una pintura da el color de cada píxel de una fila; la forma, el recorte y la opacidad los pone el pintor. Lo que cuesta
//! se prepara una vez, con todos los núcleos, antes de pintar.
//!
//! Una imagen se reduce por áreas: cada píxel es la media de lo que cae en él. Las enormes se reducen mientras se
//! descomprimen, sin tenerlas nunca enteras.
use crate::contenido::{Contexto, Matriz};
use crate::documento::{error, Documento, Error, Res};
use crate::flujo::{descomprimir, Config, Destino, Tabla};
use crate::hilos::paralelo;
use crate::objeto::{Flujo, Obj};
use crate::sombra::Degradado;
use crate::textura::{Estampa, Lectura};
use std::sync::{Arc, Mutex, OnceLock};

/// Con menos muestras que estas no compensa repartir el trabajo.
const PEQUENA: usize = 1 << 16;
/// Muestras decodificadas que se guardan por si la imagen se repite.
const GUARDAR: usize = 64 << 20;

pub enum Pintura {
    Imagen(Imagen),
    Degradado(Degradado),
    Estampa(Estampa),
}
impl Pintura {
    /// Si conviene prepararla con todos los núcleos, y no varias a la vez.
    pub fn es_grande(&self) -> bool {
        match self {
            Pintura::Imagen(i) => i.color.iter().chain(&i.alfa).any(|m| m.w as u64 * m.h as u64 > PEQUENA as u64),
            Pintura::Degradado(d) => d.es_grande(),
            Pintura::Estampa(_) => false,
        }
    }
    /// Hay que llamarla antes de `fila`.
    pub fn preparar(&self, cx: &Contexto) -> Res<()> {
        match self {
            Pintura::Imagen(i) => i.preparar(cx),
            Pintura::Degradado(d) => d.preparar(cx),
            Pintura::Estampa(e) => e.preparar(cx),
        }
    }
    /// Para leerla en un lienzo de `w` columnas. `color` es el uniforme de la pieza.
    pub fn lector(&self, w: usize, color: [f32; 3]) -> Lector<'_> {
        match self {
            Pintura::Imagen(i) => Lector::Imagen(i, color),
            Pintura::Degradado(d) => Lector::Degradado(d, w),
            Pintura::Estampa(e) => e.lectura().map_or(Lector::Nada, Lector::Estampa),
        }
    }
}
/// Da los colores de una pintura, por filas.
pub enum Lector<'a> {
    Imagen(&'a Imagen, [f32; 3]),
    Degradado(&'a Degradado, usize),
    Estampa(Lectura<'a>),
    Nada,
}
impl Lector<'_> {
    /// Los de la fila `y` desde la columna `x0`, premultiplicados.
    #[inline(always)]
    pub fn fila(&self, x0: usize, y: usize, sal: &mut [[f32; 4]]) {
        match self {
            Lector::Imagen(i, c) => {
                sal.fill([c[0], c[1], c[2], 1.0]);
                i.fila(x0, y, sal);
                if i.alfa.is_some() {
                    sal.iter_mut().for_each(|s| *s = [s[0] * s[3], s[1] * s[3], s[2] * s[3], s[3]]);
                }
            }
            Lector::Degradado(d, w) => d.fila(*w, x0, y, sal),
            Lector::Estampa(e) => e.fila(x0, y, sal),
            Lector::Nada => sal.fill([0.0; 4]),
        }
    }
}

/// Color de unas componentes de 0 a 1.
pub fn a_rgb(v: &[f32]) -> [f32; 3] {
    let f = |x: f32| x.clamp(0.0, 1.0);
    match *v {
        [g] => [f(g); 3],
        [r, g, b] => [f(r), f(g), f(b)],
        // La conversión de la especificación (10.4.2.4).
        [c, m, y, k] => [f(1.0 - c - k), f(1.0 - m - k), f(1.0 - y - k)],
        _ => [0.0; 3],
    }
}

// ---------------------------------------------------------------------------------------- muestras

/// Cómo se leen las muestras de una imagen.
pub struct Muestras {
    pub flujo: Flujo,
    pub w: usize,
    pub h: usize,
    pub bits: usize,
    /// Componentes: 1, 3 o 4.
    pub n: usize,
    /// Valor de cada componente con la muestra a cero y al máximo.
    pub decode: Vec<[f32; 2]>,
    /// En una imagen indexada, la paleta.
    pub paleta: Option<Vec<[u8; 3]>>,
    /// Muestras transparentes, entre dos valores por componente. Entonces lo que se lee es la opacidad.
    pub clave: Option<Vec<[u32; 2]>>,
}
impl Muestras {
    fn bytes_fila(&self) -> usize {
        (self.w * self.n * self.bits).div_ceil(8)
    }
    fn es_gris(&self) -> bool {
        self.clave.is_some() || self.n == 1 && self.paleta.is_none()
    }
    /// Valor de la componente `c` cuando su muestra vale `v`, de 0 a 1.
    fn valor(&self, c: usize, v: f32) -> f32 {
        let d = self.decode[c];
        d[0] + v * (d[1] - d[0])
    }
    /// Si la media de las muestras da lo mismo que la media de los colores, y se puede ir haciendo al vuelo.
    fn al_vuelo(&self, doc: &Documento) -> Res<bool> {
        Ok(self.bits == 8 && self.paleta.is_none() && self.clave.is_none() && doc.es_flate_simple(&self.flujo)?)
    }
    /// Una fila a partir de sus bytes, desde la columna `x0`. Va a `uno` si es gris y a `tres` si no.
    fn convertir(&self, b: &[u8], x0: usize, tres: &mut [[u8; 3]], uno: &mut [u8]) {
        let n = self.n;
        let max = ((1u64 << self.bits) - 1) as f32;
        let muestra = |i: usize| -> u32 {
            let en = |i: usize| b.get(i).copied().unwrap_or(0) as u32;
            match self.bits {
                8 => en(i),
                16 => en(2 * i) << 8 | en(2 * i + 1),
                k => en(i * k / 8) >> (8 - k - i * k % 8) & ((1 << k) - 1),
            }
        };
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let normal = self.decode.iter().all(|d| *d == [0.0, 1.0]);
        if let Some(clave) = &self.clave {
            for (i, s) in uno.iter_mut().enumerate() {
                let fuera = |c: usize| !(clave[c][0]..=clave[c][1]).contains(&muestra((x0 + i) * n + c));
                *s = if (0..n).any(fuera) { 255 } else { 0 };
            }
        } else if let Some(p) = &self.paleta {
            for (i, s) in tres.iter_mut().enumerate() {
                let k = (self.valor(0, muestra(x0 + i) as f32 / max) + 0.5) as usize;
                *s = p.get(k.min(p.len().saturating_sub(1))).copied().unwrap_or([0; 3]);
            }
        } else if n == 1 {
            if self.bits == 8 && normal && b.len() >= x0 + uno.len() {
                uno.copy_from_slice(&b[x0..x0 + uno.len()]);
                return;
            }
            let tabla: Vec<u8> = (0..if self.bits <= 8 { 1u32 << self.bits } else { 0 }).map(|v| byte(self.valor(0, v as f32 / max))).collect();
            for (i, s) in uno.iter_mut().enumerate() {
                let v = muestra(x0 + i);
                *s = if self.bits <= 8 { tabla[v as usize] } else { byte(self.valor(0, v as f32 / max)) };
            }
        } else if n == 3 && self.bits == 8 && normal && b.len() >= (x0 + tres.len()) * 3 {
            for (s, p) in tres.iter_mut().zip(b[x0 * 3..].chunks_exact(3)) {
                *s = [p[0], p[1], p[2]];
            }
        } else {
            for (i, s) in tres.iter_mut().enumerate() {
                let mut v = [0f32; 4];
                for (c, v) in v[..n].iter_mut().enumerate() {
                    *v = self.valor(c, muestra((x0 + i) * n + c) as f32 / max);
                }
                *s = a_rgb(&v[..n]).map(byte);
            }
        }
    }
}

/// `Decode` de una imagen, o `def` para cada una de sus `n` componentes.
pub fn decode(o: &Obj, n: usize, def: [f32; 2]) -> Vec<[f32; 2]> {
    let v: Vec<f32> = o.lista().unwrap_or(&[]).iter().map(|x| x.num().unwrap_or(0.0) as f32).collect();
    (0..n).map(|i| if v.len() >= 2 * n { [v[2 * i], v[2 * i + 1]] } else { def }).collect()
}

/// Muestras decodificadas, por filas.
pub enum Px {
    Uno(Vec<u8>),
    Tres(Vec<[u8; 3]>),
}
/// Cambia filas por columnas.
fn girar<T: Copy>(v: &[T], w: usize) -> Vec<T> {
    (0..w).flat_map(|x| v.iter().skip(x).step_by(w).copied()).collect()
}

/// De qué imagen son unas muestras: posición en el fichero, si son la opacidad de una clave de color, y qué zona.
type Clave = (u64, bool, [usize; 4]);
/// Imágenes ya decodificadas, con las muestras que tienen.
pub type Guardadas = Mutex<Vec<(Clave, Arc<Px>, usize)>>;

// ----------------------------------------------------------------------------------------- rejilla

/// Lo que coge un píxel de un eje de la rejilla: las celdas `a..b`. La primera y la última pueden contar solo en parte;
/// las de en medio pesan 1, y el total se multiplica por `inv`.
#[derive(Clone, Copy)]
struct Cacho {
    a: u32,
    b: u32,
    pa: f32,
    pb: f32,
    inv: f32,
}
impl Cacho {
    fn peso(&self, i: u32) -> f32 {
        if i == self.a {
            self.pa
        } else if i + 1 == self.b {
            self.pb
        } else {
            1.0
        }
    }
    /// De `s0` a `s1`, en celdas, de las `n` que hay. Fuera se repite la del borde.
    fn entre(s0: f64, s1: f64, n: usize) -> Cacho {
        let (s0, s1) = (s0.min(s1).clamp(0.0, n as f64), s0.max(s1).clamp(0.0, n as f64));
        let a = (s0 as usize).min(n - 1);
        let b = (s1.ceil() as usize).clamp(a + 1, n);
        if b == a + 1 {
            return Cacho { a: a as u32, b: b as u32, pa: 1.0, pb: 1.0, inv: 1.0 };
        }
        let (pa, pb) = ((a + 1) as f64 - s0, s1 - (b - 1) as f64);
        Cacho { a: a as u32, b: b as u32, pa: pa as f32, pb: pb as f32, inv: (1.0 / (pa + pb + (b - a - 2) as f64)) as f32 }
    }
}

enum Lecturas {
    /// Los ejes de la imagen van con los de la pantalla: qué celdas coge cada columna y cada fila.
    Recta { col: Vec<Cacho>, fil: Vec<Cacho> },
    /// De píxeles a celdas, y cuántas lecturas por lado se hacen en cada píxel.
    Libre { inv: Matriz, n: usize },
}
pub struct Rejilla {
    w: usize,
    h: usize,
    px: Arc<Px>,
    lectura: Lecturas,
}

/// Fronteras de celdas en un eje: las de los píxeles, redondeadas.
fn fronteras(s: impl Fn(usize) -> f64, n: usize, tope: usize) -> Vec<u32> {
    let mut v: Vec<u32> = (0..=n).map(|i| (s(i) + 0.5).floor().clamp(0.0, tope as f64) as u32).collect();
    v.sort_unstable();
    v.dedup();
    v
}

impl Rejilla {
    /// `inv` lleva de píxeles a muestras. `None` si no se ve.
    fn hacer(cx: &Contexto, m: &Muestras, inv: &Matriz) -> Res<Option<Rejilla>> {
        let (w, h) = (cx.w, cx.h);
        let nada = 1e-9 * (inv[0].abs() + inv[1].abs() + inv[2].abs() + inv[3].abs());
        let recta = inv[1].abs() <= nada && inv[2].abs() <= nada;
        let girada = inv[0].abs() <= nada && inv[3].abs() <= nada;
        // Zona de la imagen que se ve.
        let (fw, fh) = (w as f64, h as f64);
        let esquinas = [(0.0, 0.0), (fw, 0.0), (0.0, fh), (fw, fh)].map(|(x, y)| (inv[0] * x + inv[2] * y + inv[4], inv[1] * x + inv[3] * y + inv[5]));
        let rango = |v: [f64; 4], n: usize| {
            let (a, b) = v.iter().fold((f64::MAX, f64::MIN), |m, &x| (m.0.min(x), m.1.max(x)));
            (a.floor().clamp(0.0, n as f64) as usize, b.ceil().clamp(0.0, n as f64) as usize)
        };
        let ((x0, x1), (y0, y1)) = (rango(esquinas.map(|e| e.0), m.w), rango(esquinas.map(|e| e.1), m.h));
        if x0 >= x1 || y0 >= y1 {
            return Ok(None);
        }
        // Muestras por píxel en cada eje de la imagen.
        let (ru, rv) = (inv[0].hypot(inv[2]), inv[1].hypot(inv[3]));
        let enorme = m.bytes_fila() as u64 * m.h as u64 > cx.comun.imagen_enorme && ru.min(rv) >= 4.0 && m.al_vuelo(cx.doc)?;
        if recta || girada {
            // Posición en la imagen de cada columna de la pantalla (o fila, si está girada), y al revés.
            let (a, b) = if recta { ([inv[0], inv[4]], [inv[3], inv[5]]) } else { ([inv[2], inv[4]], [inv[1], inv[5]]) };
            let (nx, ny) = if recta { (w, h) } else { (h, w) };
            let (sx, sy) = (|i: usize| a[0] * i as f64 + a[1], |i: usize| b[0] * i as f64 + b[1]);
            let (px, cw, ch, cachos_x, cachos_y);
            if enorme {
                let (xb, yb) = (fronteras(sx, nx, m.w), fronteras(sy, ny, m.h));
                if xb.len() < 2 || yb.len() < 2 {
                    return Ok(None);
                }
                (cw, ch) = (xb.len() - 1, yb.len() - 1);
                px = Arc::new(reducir(cx.doc, m, &xb, &yb)?);
                // Cada píxel coge justo la celda hecha a su medida.
                let cachos = |s: &dyn Fn(usize) -> f64, n: usize, b: &[u32]| -> Vec<Cacho> {
                    let en = |v: f64| b.partition_point(|&x| (x as f64) < (v + 0.5).floor()).min(b.len() - 1) as f64;
                    (0..n).map(|i| Cacho::entre(en(s(i)), en(s(i + 1)), b.len() - 1)).collect()
                };
                (cachos_x, cachos_y) = (cachos(&sx, nx, &xb), cachos(&sy, ny, &yb));
            } else {
                (cw, ch) = (x1 - x0, y1 - y0);
                px = entera(cx, m, [x0, y0, x1, y1])?;
                let cachos = |s: &dyn Fn(usize) -> f64, n: usize, o: usize, t: usize| -> Vec<Cacho> {
                    (0..n).map(|i| Cacho::entre(s(i) - o as f64, s(i + 1) - o as f64, t)).collect()
                };
                (cachos_x, cachos_y) = (cachos(&sx, nx, x0, cw), cachos(&sy, ny, y0, ch));
            }
            if recta {
                return Ok(Some(Rejilla { w: cw, h: ch, px, lectura: Lecturas::Recta { col: cachos_x, fil: cachos_y } }));
            }
            let px = Arc::new(match &*px {
                Px::Uno(v) => Px::Uno(girar(v, cw)),
                Px::Tres(v) => Px::Tres(girar(v, cw)),
            });
            return Ok(Some(Rejilla { w: ch, h: cw, px, lectura: Lecturas::Recta { col: cachos_y, fil: cachos_x } }));
        }
        let (px, cw, ch, kx, ky);
        if enorme {
            (kx, ky) = ((ru / 3.0) as usize, (rv / 3.0) as usize);
            let b = |a: usize, b: usize, k: usize| -> Vec<u32> { (a..b).step_by(k).chain([b]).map(|v| v as u32).collect() };
            let (xb, yb) = (b(x0, x1, kx), b(y0, y1, ky));
            (cw, ch) = (xb.len() - 1, yb.len() - 1);
            px = Arc::new(reducir(cx.doc, m, &xb, &yb)?);
        } else {
            (kx, ky, cw, ch) = (1, 1, x1 - x0, y1 - y0);
            px = entera(cx, m, [x0, y0, x1, y1])?;
        }
        let (fx, fy) = (1.0 / kx as f64, 1.0 / ky as f64);
        let inv = [inv[0] * fx, inv[1] * fy, inv[2] * fx, inv[3] * fy, (inv[4] - x0 as f64) * fx, (inv[5] - y0 as f64) * fy];
        let n = (4.0 * (ru * fx).max(rv * fy)).ceil().clamp(3.0, 16.0) as usize;
        Ok(Some(Rejilla { w: cw, h: ch, px, lectura: Lecturas::Libre { inv, n } }))
    }

    /// Media de lo que cae en cada uno de los `n` píxeles desde `x0`. `a` da los valores de una muestra.
    fn leer<T: Copy, const N: usize>(&self, px: &[T], a: impl Fn(T) -> [f32; N], x0: usize, y: usize, n: usize, mut sal: impl FnMut(usize, [f32; N])) {
        match &self.lectura {
            Lecturas::Recta { col, fil } => {
                let f = fil[y];
                let col = &col[x0..x0 + n];
                // Primero se juntan las filas, si son varias.
                let c0 = col.iter().map(|c| c.a).min().unwrap_or(0);
                let c1 = col.iter().map(|c| c.b).max().unwrap_or(0);
                let mut suma = vec![[0f32; N]; (c1 - c0) as usize];
                for j in f.a..f.b {
                    let p = f.peso(j) * f.inv;
                    for (s, &v) in suma.iter_mut().zip(&px[j as usize * self.w + c0 as usize..]) {
                        let v = a(v);
                        (0..N).for_each(|k| s[k] += v[k] * p);
                    }
                }
                for (i, c) in col.iter().enumerate() {
                    let mut s = [0f32; N];
                    for j in c.a..c.b {
                        let (v, p) = (suma[(j - c0) as usize], c.peso(j));
                        (0..N).for_each(|k| s[k] += v[k] * p);
                    }
                    sal(i, s.map(|v| v * c.inv));
                }
            }
            Lecturas::Libre { inv, n: lado } => {
                let paso = 1.0 / *lado as f64;
                for i in 0..n {
                    let mut s = [0f32; N];
                    for k in 0..lado * lado {
                        let (x, y) = ((x0 + i) as f64 + ((k % lado) as f64 + 0.5) * paso, y as f64 + ((k / lado) as f64 + 0.5) * paso);
                        let (u, v) = (inv[0] * x + inv[2] * y + inv[4], inv[1] * x + inv[3] * y + inv[5]);
                        // Al convertir a entero, lo negativo se queda en cero.
                        let v = a(px[(v as usize).min(self.h - 1) * self.w + (u as usize).min(self.w - 1)]);
                        (0..N).for_each(|k| s[k] += v[k]);
                    }
                    sal(i, s.map(|v| v * (paso * paso) as f32));
                }
            }
        }
    }
}

/// Todas las muestras de la zona `z` (x0, y0, x1, y1).
fn entera(cx: &Contexto, m: &Muestras, z: [usize; 4]) -> Res<Arc<Px>> {
    let clave = (m.flujo.pos, m.clave.is_some(), z);
    if let Some((_, p, _)) = cx.comun.imagenes.lock().unwrap().iter().find(|g| g.0 == clave) {
        return Ok(p.clone());
    }
    let (w, h) = (z[2] - z[0], z[3] - z[1]);
    if w as u64 * h as u64 > 1 << 30 {
        return error("imagen demasiado grande");
    }
    let fila = m.bytes_fila();
    let d = cx.doc.datos(&m.flujo)?;
    let gris = m.es_gris();
    let (mut uno, mut tres) = (vec![0u8; if gris { w * h } else { 0 }], vec![[0u8; 3]; if gris { 0 } else { w * h }]);
    {
        // Por bloques de filas.
        let alto = if w * h < PEQUENA { h } else { (PEQUENA / 4 / w).max(1) };
        let (mut u, mut t) = (uno.chunks_mut(w * alto), tres.chunks_mut(w * alto));
        let bloques: Vec<_> = (0..h.div_ceil(alto)).map(|_| Mutex::new((u.next().unwrap_or_default(), t.next().unwrap_or_default()))).collect();
        paralelo(bloques.len(), || (), |_, i| {
            let (u, t) = &mut *bloques[i].lock().unwrap();
            for j in 0..alto.min(h - i * alto) {
                let y = z[1] + i * alto + j;
                let b = d.get(y * fila..).unwrap_or_default();
                let b = &b[..b.len().min(fila)];
                let r = j * w..(j + 1) * w;
                if gris {
                    m.convertir(b, z[0], &mut [], &mut u[r]);
                } else {
                    m.convertir(b, z[0], &mut t[r], &mut []);
                }
            }
        });
    }
    let p = Arc::new(if gris { Px::Uno(uno) } else { Px::Tres(tres) });
    let mut g = cx.comun.imagenes.lock().unwrap();
    if g.iter().map(|x| x.2).sum::<usize>() + w * h < GUARDAR {
        g.push((clave, p.clone(), w * h));
    }
    Ok(p)
}

// --------------------------------------------------------------------------------------- reducción

/// Media por celdas de una imagen que se va descomprimiendo.
struct Reductor<'a> {
    m: &'a Muestras,
    xb: &'a [u32],
    yb: &'a [u32],
    filas: Vec<Mutex<Fila>>,
}
struct Fila {
    /// Bytes que aún no han llegado.
    faltan: u64,
    suma: Vec<u64>,
    px: Vec<u8>,
}
impl Destino for Reductor<'_> {
    fn recibir(&self, pos: u64, d: &[u16], t: &Tabla) {
        match self.m.n {
            1 => self.sumar::<1>(pos, d, t),
            3 => self.sumar::<3>(pos, d, t),
            _ => self.sumar::<4>(pos, d, t),
        }
    }
}
impl Reductor<'_> {
    fn sumar<const N: usize>(&self, mut pos: u64, mut d: &[u16], t: &Tabla) {
        let fila = self.m.bytes_fila() as u64;
        // Fuera de las filas que se ven no hay nada que hacer.
        let (ini, fin) = (self.yb[0] as u64 * fila, *self.yb.last().unwrap() as u64 * fila);
        let salta = ini.saturating_sub(pos).min(d.len() as u64);
        (d, pos) = (&d[salta as usize..], pos + salta);
        d = &d[..(d.len() as u64).min(fin.saturating_sub(pos)) as usize];
        let mut acum = vec![0u64; (self.xb.len() - 1) * N];
        while !d.is_empty() {
            let y = (pos / fila) as u32;
            let j = self.yb.partition_point(|&b| b <= y) - 1;
            let n = (self.yb[j + 1] as u64 * fila - pos).min(d.len() as u64) as usize;
            let (mut a, b) = d.split_at(n);
            d = b;
            acum.fill(0);
            while !a.is_empty() {
                let c = (pos % fila) as usize;
                let k = (fila as usize - c).min(a.len());
                sumar_fila::<N>(&mut acum, self.xb, &a[..k], c, t);
                a = &a[k..];
                pos += k as u64;
            }
            let f = &mut *self.filas[j].lock().unwrap();
            f.suma.resize(acum.len(), 0);
            f.suma.iter_mut().zip(&acum).for_each(|(s, a)| *s += a);
            f.faltan -= n as u64;
            if f.faltan == 0 {
                self.cerrar(f, j);
            }
        }
    }
    /// De sumas a colores, y suelta la memoria de las sumas.
    fn cerrar(&self, f: &mut Fila, j: usize) {
        let suma = std::mem::take(&mut f.suma);
        let m = self.m;
        let alto = (self.yb[j + 1] - self.yb[j]) as u64;
        let normal = m.n != 4 && m.decode.iter().all(|d| *d == [0.0, 1.0]);
        f.px.reserve_exact((self.xb.len() - 1) * m.n.min(3));
        for (s, b) in suma.chunks_exact(m.n).zip(self.xb.windows(2)) {
            let area = alto * (b[1] - b[0]) as u64;
            if normal {
                f.px.extend(s.iter().map(|s| ((s + area / 2) / area) as u8));
                continue;
            }
            let mut v = [0f32; 4];
            for (c, &s) in s.iter().enumerate() {
                v[c] = m.valor(c, (s as f64 / (area as f64 * 255.0)) as f32);
            }
            let c = a_rgb(&v[..m.n]).map(|v| (v * 255.0 + 0.5) as u8);
            f.px.extend(&c[..m.n.min(3)]);
        }
    }
}
/// Suma un tramo de una fila, que puede empezar y acabar a mitad de una muestra. `col` es su primer byte.
#[inline(always)]
fn sumar_fila<const N: usize>(acum: &mut [u64], xb: &[u32], mut a: &[u16], mut col: usize, t: &Tabla) {
    let ini = xb[0] as usize * N;
    if col < ini {
        a = &a[(ini - col).min(a.len())..];
        col = ini;
    }
    let mut x = xb.partition_point(|&b| b as usize * N <= col) - 1;
    while !a.is_empty() && x + 1 < xb.len() {
        let k = (xb[x + 1] as usize * N - col).min(a.len());
        let (celda, resto) = a.split_at(k);
        let c = col % N;
        // En trozos, para que las sumas quepan en 32 bits.
        for p in celda.chunks(N << 20) {
            let mut s = [0u32; N];
            let mut it = p.chunks_exact(N);
            for p in &mut it {
                for i in 0..N {
                    s[i] += t[p[i] as usize] as u32;
                }
            }
            for (i, &p) in it.remainder().iter().enumerate() {
                s[i] += t[p as usize] as u32;
            }
            for i in 0..N {
                acum[x * N + (c + i) % N] += s[i] as u64;
            }
        }
        a = resto;
        col += k;
        x += 1;
    }
}

fn reducir(doc: &Documento, m: &Muestras, xb: &[u32], yb: &[u32]) -> Res<Px> {
    let (pos, len) = doc.situar(&m.flujo)?;
    let nueva = |b: &[u32]| Mutex::new(Fila { faltan: (b[1] - b[0]) as u64 * m.bytes_fila() as u64, suma: Vec::new(), px: Vec::new() });
    let r = Reductor { m, xb, yb, filas: yb.windows(2).map(nueva).collect() };
    descomprimir(doc.fichero(), pos, len, Config { zona: 256 * 1024, ..Config::default() }, &r)?;
    let (w, h) = (xb.len() - 1, yb.len() - 1);
    let mut px = Vec::with_capacity(w * h * m.n.min(3));
    for (j, f) in r.filas.iter().enumerate() {
        let f = &mut *f.lock().unwrap();
        if f.faltan > 0 {
            // Faltan datos: cuentan como ceros.
            f.suma.resize(w * m.n, 0);
            r.cerrar(f, j);
        }
        px.append(&mut f.px);
    }
    Ok(if m.n == 1 { Px::Uno(px) } else { Px::Tres(px.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect()) })
}

// ------------------------------------------------------------------------------------------ imagen

pub struct Imagen {
    /// Sin color es una plantilla: lo pone la pieza.
    pub color: Option<Muestras>,
    pub alfa: Option<Muestras>,
    /// Del cuadrado unidad a la pantalla. Se puede invertir.
    pub m: Matriz,
    /// Color y opacidad, ya preparados.
    pub lista: OnceLock<Result<[Option<Rejilla>; 2], String>>,
}
impl Imagen {
    fn preparar(&self, cx: &Contexto) -> Res<()> {
        let m = &self.m;
        let det = m[0] * m[3] - m[1] * m[2];
        let hacer = |s: &Option<Muestras>| {
            let Some(s) = s else { return Ok(None) };
            // La primera fila de la imagen es la de arriba, y en el cuadrado unidad arriba es y = 1.
            let (w, h) = (s.w as f64 / det, -(s.h as f64) / det);
            let inv = [
                m[3] * w,
                -m[1] * h,
                -m[2] * w,
                m[0] * h,
                (m[2] * m[5] - m[3] * m[4]) * w,
                (m[1] * m[4] - m[0] * m[5]) * h + s.h as f64,
            ];
            Rejilla::hacer(cx, s, &inv).map_err(|e| e.0)
        };
        let r = self.lista.get_or_init(|| Ok([hacer(&self.color)?, hacer(&self.alfa)?]));
        r.as_ref().map(|_| ()).map_err(|e| Error(e.clone()))
    }
    fn fila(&self, x0: usize, y: usize, sal: &mut [[f32; 4]]) {
        let Some(Ok([color, alfa])) = self.lista.get() else { return };
        let n = sal.len();
        const K: f32 = 1.0 / 255.0;
        if let Some(r) = color {
            match &*r.px {
                Px::Uno(v) => r.leer(v, |v| [v as f32], x0, y, n, |i, [g]| sal[i] = [g * K, g * K, g * K, 1.0]),
                Px::Tres(v) => r.leer(v, |v| v.map(|c| c as f32), x0, y, n, |i, c| sal[i] = [c[0] * K, c[1] * K, c[2] * K, 1.0]),
            }
        }
        if let Some(Rejilla { px, .. }) = alfa {
            if let Px::Uno(v) = &**px {
                alfa.as_ref().unwrap().leer(v, |v| [v as f32], x0, y, n, |i, [a]| sal[i][3] = a * K);
            }
        }
    }
}
