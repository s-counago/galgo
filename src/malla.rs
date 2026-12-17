//! Mallas de triángulos (sombreados de tipo 4 y 5).
//!
//! Se pinta por muestras, varias por píxel: en cada una queda el último triángulo del fichero que la tapa. Como cada
//! muestra guarda, además del color, qué número de triángulo es, da igual en qué orden se pinten: cada hilo pinta los
//! del trozo que acaba de descomprimir.
use crate::contenido::{Contexto, Matriz};
use crate::documento::{Error, Res};
use crate::flujo::{a_bytes, descomprimir, Config, Destino, Tabla};
use crate::hilos::paralelo;
use crate::objeto::Flujo;
use crate::sombra::{color, Sombra};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

/// Si hay más triángulos por píxel que estos, una muestra en el centro de cada píxel; si no, dos por dos.
const DENSA: f64 = 4.0;
/// Posiciones por muestra.
const FINURA: i32 = 256;
/// Un cuadro cuya caja no pasa de estas muestras por lado va por el camino rápido.
const MENUDO: i32 = 8;

pub struct Datos {
    pub flujo: Flujo,
    /// Vértices por fila, o cero si los triángulos van sueltos.
    pub columnas: usize,
    /// Bits del indicador, de cada coordenada y de cada componente.
    pub bits: [usize; 3],
    /// Componentes que hay en los datos.
    pub k: usize,
    pub deco: Vec<[f64; 2]>,
    /// Si la componente es el parámetro de una función, sus colores.
    pub tabla: Option<Vec<[f32; 3]>>,
}

pub struct Malla {
    sombra: Arc<Sombra>,
    m: Matriz,
    w: usize,
    h: usize,
    lista: OnceLock<Result<Vec<[u8; 4]>, String>>,
}

/// Vértices ya en posiciones, con el centro de cada muestra en un múltiplo de FINURA.
#[derive(Default)]
struct Vertices {
    x: Vec<i32>,
    y: Vec<i32>,
    /// La primera muestra que no queda a la izquierda, y lo mismo hacia abajo. Fuera de la imagen, la más cercana.
    i: Vec<i16>,
    j: Vec<i16>,
    c: Vec<u32>,
}
/// Las muestras que abarca cada cuadro de una fila: desde `x0`, `y0` hasta antes de `x1`, `y1`.
#[derive(Default)]
struct Cajas {
    x0: Vec<i16>,
    x1: Vec<i16>,
    y0: Vec<i16>,
    y1: Vec<i16>,
}

struct Trama<'a> {
    d: &'a Datos,
    /// De las coordenadas tal como están en los datos a posiciones.
    m: [f32; 6],
    w: usize,
    h: usize,
    /// Número del triángulo más uno en los 32 bits altos, y el color.
    v: Vec<AtomicU64>,
    /// Bytes de cada vértice.
    paso: usize,
    /// Principios y finales de los trozos, con las filas que no están enteras en uno solo.
    sueltos: Mutex<Vec<(u64, Vec<u8>)>>,
    memorias: Mutex<Vec<Memoria>>,
}
#[derive(Default)]
struct Memoria {
    b: Vec<u8>,
    filas: [Vertices; 2],
    cajas: Cajas,
}

impl Datos {
    fn paso(&self) -> usize {
        (self.bits[0] + 2 * self.bits[1] + self.k * self.bits[2]).div_ceil(8)
    }
}
fn bits(b: &[u8], ini: usize, n: usize) -> u32 {
    let mut v = 0u64;
    for &c in &b[ini / 8..(ini + n).div_ceil(8)] {
        v = v << 8 | c as u64;
    }
    let sobran = (ini + n).div_ceil(8) * 8 - ini - n;
    (v >> sobran & ((1u64 << n) - 1)) as u32
}

impl Malla {
    pub fn nueva(sombra: Arc<Sombra>, m: Matriz, w: usize, h: usize) -> Malla {
        Malla { sombra, m, w, h, lista: OnceLock::new() }
    }
    pub fn sirve(&self, m: &Matriz, w: usize, h: usize) -> bool {
        self.m == *m && (self.w, self.h) == (w, h)
    }
    pub fn preparar(&self, cx: &Contexto) -> Res<()> {
        let r = self.lista.get_or_init(|| self.pintar(cx).map_err(|e| e.0));
        r.as_ref().map(|_| ()).map_err(|e| Error(e.clone()))
    }
    pub fn fila(&self, x0: usize, y: usize, sal: &mut [[f32; 4]]) {
        let Some(Ok(v)) = self.lista.get() else { return };
        const K: f32 = 1.0 / 255.0;
        for (s, v) in sal.iter_mut().zip(&v[y * self.w + x0..]) {
            let a = v[3] as f32 * K;
            *s = [v[0] as f32 * (a * K), v[1] as f32 * (a * K), v[2] as f32 * (a * K), a];
        }
    }
    fn pintar(&self, cx: &Contexto) -> Res<Vec<[u8; 4]>> {
        let Some(d) = self.sombra.malla() else { return Ok(vec![[0; 4]; self.w * self.h]) };
        let vertices = cx.doc.situar(&d.flujo).map_or(0, |(_, len)| len) / d.paso() as u64; // comprimidos, pero da una idea
        // Lo que ocupan en la pantalla todas las posiciones que caben en los datos.
        let m = &self.m;
        let area = (m[0] * m[3] - m[1] * m[2]).abs() * ((d.deco[0][1] - d.deco[0][0]) * (d.deco[1][1] - d.deco[1][0])).abs();
        let lado = if d.columnas > 0 && 2.0 * vertices as f64 > DENSA * area { 1 } else { 2 };
        let (m, s) = (&self.m, (lado * FINURA as usize) as f64);
        let max = ((1u64 << d.bits[1].min(31)) - 1) as f64;
        let [(ax, bx), (ay, by)] = [0, 1].map(|i| ((d.deco[i][1] - d.deco[i][0]) / max, d.deco[i][0]));
        let medio = FINURA as f64 / 2.0;
        let t = Trama {
            d,
            m: [
                m[0] * ax * s,
                m[1] * ax * s,
                m[2] * ay * s,
                m[3] * ay * s,
                (m[0] * bx + m[2] * by + m[4]) * s - medio,
                (m[1] * bx + m[3] * by + m[5]) * s - medio,
            ]
            .map(|v| v as f32),
            w: self.w * lado,
            h: self.h * lado,
            v: (0..self.w * self.h * lado * lado).map(|_| AtomicU64::new(0)).collect(),
            paso: d.paso(),
            sueltos: Mutex::default(),
            memorias: Mutex::default(),
        };
        if d.columnas > 0 && cx.doc.es_flate_simple(&d.flujo)? {
            let (pos, len) = cx.doc.situar(&d.flujo)?;
            descomprimir(cx.doc.fichero(), pos, len, Config { zona: 256 * 1024, ..Config::default() }, &t)?;
            t.coser();
        } else {
            let b = cx.doc.datos(&d.flujo)?;
            if d.columnas > 0 {
                let fila = t.paso * d.columnas;
                let n = b.len() / fila;
                const FILAS: usize = 8;
                paralelo(n.saturating_sub(1).div_ceil(FILAS), Memoria::default, |mem, i| {
                    t.filas(&b[i * FILAS * fila..((i + 1) * FILAS + 1).min(n) * fila], i * FILAS, mem);
                });
            } else {
                t.sueltos(&b);
            }
        }
        // De muestras a píxeles.
        let mut px = vec![[0u8; 4]; self.w * self.h];
        let partes: Vec<_> = px.chunks_mut(self.w * 16).map(Mutex::new).collect();
        paralelo(partes.len(), || (), |_, i| {
            for (j, s) in partes[i].lock().unwrap().iter_mut().enumerate() {
                let (x, y) = (j % self.w, i * 16 + j / self.w);
                let (mut c, mut n) = ([0u32; 3], 0);
                for k in 0..lado * lado {
                    let v = t.v[(y * lado + k / lado) * t.w + x * lado + k % lado].load(Relaxed);
                    if v > 0 {
                        n += 1;
                        (0..3).for_each(|i| c[i] += v as u32 >> (8 * i) & 255);
                    }
                }
                if n > 0 {
                    *s = [(c[0] + n / 2) / n, (c[1] + n / 2) / n, (c[2] + n / 2) / n, n * 255 / (lado * lado) as u32].map(|v| v as u8);
                }
            }
        });
        drop(partes);
        Ok(px)
    }
}

impl Destino for Trama<'_> {
    fn recibir(&self, pos: u64, d: &[u16], tabla: &Tabla) {
        let mut mem = self.memorias.lock().unwrap().pop().unwrap_or_default();
        let mut b = std::mem::take(&mut mem.b);
        if b.len() < d.len() {
            b.resize(d.len(), 0);
        }
        a_bytes(d, tabla, &mut b[..d.len()]);
        self.trozo(pos, &b[..d.len()], &mut mem);
        mem.b = b;
        self.memorias.lock().unwrap().push(mem);
    }
}

impl Trama<'_> {
    /// Pinta las filas enteras de un trozo y guarda lo que hará falta para unirlo con los de al lado.
    fn trozo(&self, pos: u64, b: &[u8], mem: &mut Memoria) {
        let fila = (self.paso * self.d.columnas) as u64;
        let fin = pos + b.len() as u64;
        let (j0, j1) = (pos.div_ceil(fila), fin / fila);
        if j1 < j0 + 2 {
            self.sueltos.lock().unwrap().push((pos, b.to_vec()));
            return;
        }
        let en = |j: u64| (j * fila - pos) as usize;
        // Cada lado se lleva una fila entera: la comparten los dos que la necesitan.
        let puntas = [(pos, b[..en(j0 + 1)].to_vec()), ((j1 - 1) * fila, b[en(j1 - 1)..].to_vec())];
        self.sueltos.lock().unwrap().extend(puntas);
        self.filas(&b[en(j0)..en(j1)], j0 as usize, mem);
    }
    /// Pinta lo que queda entre trozo y trozo.
    fn coser(&self) {
        let mut v = std::mem::take(&mut *self.sueltos.lock().unwrap());
        v.sort_by_key(|s| s.0);
        let fila = (self.paso * self.d.columnas) as u64;
        let mut juntos: Vec<(u64, Vec<u8>)> = Vec::new();
        for (pos, b) in v {
            match juntos.last_mut() {
                Some((p, a)) if *p + a.len() as u64 == pos => a.extend(b),
                _ => juntos.push((pos, b)),
            }
        }
        paralelo(juntos.len(), Memoria::default, |mem, i| {
            let (pos, b) = &juntos[i];
            let (j0, j1) = (pos.div_ceil(fila), (pos + b.len() as u64) / fila);
            if j1 > j0 + 1 {
                self.filas(&b[(j0 * fila - pos) as usize..(j1 * fila - pos) as usize], j0 as usize, mem);
            }
        });
    }

    fn vertices(&self, b: &[u8], s: &mut Vertices) {
        let n = b.len() / self.paso;
        for v in [&mut s.x, &mut s.y] {
            v.resize(n, 0);
        }
        for v in [&mut s.i, &mut s.j] {
            v.resize(n, 0);
        }
        s.c.resize(n, 0);
        self.leer(b, &mut s.x, &mut s.y, &mut s.c);
        let m = self.m;
        let (w, h) = (self.w as i32, self.h as i32);
        for (((x, y), i), j) in s.x.iter_mut().zip(&mut s.y).zip(&mut s.i).zip(&mut s.j) {
            let (u, v) = (*x as f32, *y as f32);
            // Lo que se sale mucho se aplasta: no cabría en las cuentas.
            let cabe = |v: f32| if v > -268435456.0 { if v < 268435456.0 { v } else { 268435456.0 } } else { -268435456.0 };
            *x = cabe(m[0] * u + m[2] * v + m[4]) as i32;
            *y = cabe(m[1] * u + m[3] * v + m[5]) as i32;
            *i = ((*x + FINURA - 1) >> 8).clamp(0, w) as i16;
            *j = ((*y + FINURA - 1) >> 8).clamp(0, h) as i16;
        }
    }
    /// Las coordenadas, tal como están, y los colores.
    fn leer(&self, b: &[u8], xs: &mut [i32], ys: &mut [i32], cs: &mut [u32]) {
        let [bf, bc, bk] = self.d.bits;
        let sal = xs.iter_mut().zip(ys).zip(cs);
        let d = self.d;
        let normal = d.deco[2..].iter().all(|d| *d == [0.0, 1.0]);
        if (bf, bc, bk, d.k) == (0, 16, 8, 3) && normal {
            for (v, ((x, y), c)) in b.chunks_exact(7).zip(sal) {
                *x = u16::from_be_bytes([v[0], v[1]]) as i32;
                *y = u16::from_be_bytes([v[2], v[3]]) as i32;
                *c = v[4] as u32 | (v[5] as u32) << 8 | (v[6] as u32) << 16;
            }
            return;
        }
        let max = ((1u64 << bk) - 1) as f64;
        for (v, ((x, y), cc)) in b.chunks_exact(self.paso).zip(sal) {
            let c = |i: usize| bits(v, bf + 2 * bc + i * bk, bk) as f64 / max;
            let color = if d.tabla.is_some() {
                (c(0) * ((1 << 24) - 1) as f64) as u32 // el parámetro, a falta de buscarlo en la tabla
            } else {
                let mut f = [0f64; 4];
                (0..d.k).for_each(|i| f[i] = d.deco[2 + i][0] + c(i) * (d.deco[2 + i][1] - d.deco[2 + i][0]));
                let r = color(&f[..d.k]).map(|v| (v * 255.0 + 0.5) as u32);
                r[0] | r[1] << 8 | r[2] << 16
            };
            // Con 32 bits, la mitad de arriba se leería negativa.
            let en = |v: u32| if bc == 32 { (v >> 1) as i32 } else { v as i32 };
            (*x, *y, *cc) = (en(bits(v, bf, bc)), en(bits(v, bf + bc, bc)), color);
        }
    }

    /// Filas enteras de vértices seguidas, la primera de ellas la `j0`.
    fn filas(&self, b: &[u8], j0: usize, mem: &mut Memoria) {
        let n = self.d.columnas;
        let [a, c] = &mut mem.filas;
        let (mut arriba, mut abajo) = (a, c);
        let q = &mut mem.cajas;
        for v in [&mut q.x0, &mut q.x1, &mut q.y0, &mut q.y1] {
            v.resize(n - 1, 0);
        }
        for (j, fila) in b.chunks_exact(n * self.paso).enumerate() {
            std::mem::swap(&mut arriba, &mut abajo);
            self.vertices(fila, abajo);
            if j == 0 {
                continue;
            }
            let extremos = |a: &[i16], b: &[i16], min: &mut [i16], max: &mut [i16]| {
                let (a, a1, b, b1) = (&a[..n - 1], &a[1..n], &b[..n - 1], &b[1..n]);
                let (min, max) = (&mut min[..n - 1], &mut max[..n - 1]);
                for k in 0..n - 1 {
                    min[k] = a[k].min(a1[k]).min(b[k].min(b1[k]));
                    max[k] = a[k].max(a1[k]).max(b[k].max(b1[k]));
                }
            };
            extremos(&arriba.i, &abajo.i, &mut q.x0, &mut q.x1);
            extremos(&arriba.j, &abajo.j, &mut q.y0, &mut q.y1);
            let base = ((j0 + j - 1) * (n - 1)) as u64 * 2;
            for (k, (((&x0, &x1), &y0), &y1)) in q.x0.iter().zip(&q.x1).zip(&q.y0).zip(&q.y1).enumerate() {
                // Un cuadro que no pasa por el centro de ninguna muestra no se ve.
                if x0 >= x1 || y0 >= y1 {
                    continue;
                }
                let v = |s: &Vertices, k: usize| [s.x[k], s.y[k], s.c[k] as i32];
                let (p, q, r, s) = (v(arriba, k), v(arriba, k + 1), v(abajo, k), v(abajo, k + 1));
                let o = base + 2 * k as u64 + 1;
                let caja = [x0, y0, x1, y1].map(|v| v as i32);
                if !self.cuadro(o, [p, q, r, s], caja) {
                    self.triangulo(o, p, q, r);
                    self.triangulo(o + 1, q, r, s);
                }
            }
        }
    }
    /// Los dos triángulos `pqr` y `qrs`, a la vez. Falso si son demasiado grandes: en un cuadro menudo todas las cuentas
    /// son enteros de menos de 24 bits, así que en coma flotante salen exactas.
    #[inline(always)]
    fn cuadro(&self, o: u64, v: [[i32; 3]; 4], [x0, y0, x1, y1]: [i32; 4]) -> bool {
        // Los vértices, y no solo las muestras, tienen que estar cerca: la caja puede venir recortada por la imagen.
        const T: i32 = MENUDO * FINURA;
        let (ox, oy) = (x0 * FINURA, y0 * FINURA);
        let p = v.map(|v| [v[0] - ox, v[1] - oy]);
        let lejos = p.iter().fold(0, |l, p| l | (p[0] + FINURA) | (p[1] + FINURA) | (T - p[0]) | (T - p[1]));
        if lejos < 0 {
            return false;
        }
        let p = p.map(|p| p.map(|v| v as f32));
        let c = v.map(|v| v[2] as u32);
        for y in 0..y1 - y0 {
            let py = (y * FINURA) as f32;
            let dy = p.map(|p| p[1] - py);
            let fila = (y0 + y) as usize * self.w + x0 as usize;
            for x in 0..x1 - x0 {
                let px = (x * FINURA) as f32;
                let dx = p.map(|p| p[0] - px);
                // Vistos desde la muestra, un producto por cada lado: lo que pesa el vértice de enfrente.
                let cruz = |a: usize, b: usize| dx[a] * dy[b] - dy[a] * dx[b];
                let comun = cruz(1, 2);
                let (t1, t2) = ([comun, cruz(2, 0), cruz(0, 1)], [cruz(2, 3), cruz(3, 1), comun]);
                let dentro = |t: [f32; 3], l: [usize; 3]| {
                    let (min, max) = (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]));
                    if min > 0.0 || max < 0.0 {
                        return true;
                    }
                    if min < 0.0 && max > 0.0 || min == max {
                        return false;
                    }
                    // Justo en un lado: es solo de uno de los dos triángulos que lo comparten.
                    let s = if max > 0.0 { 1.0 } else { -1.0 };
                    (0..3).all(|i| {
                        let (a, b) = (l[(i + 1) % 3], l[(i + 2) % 3]);
                        let (x, y) = ((dx[b] - dx[a]) * s, (dy[b] - dy[a]) * s);
                        t[i] != 0.0 || y < 0.0 || y == 0.0 && x > 0.0
                    })
                };
                let (t, c, o) = if dentro(t2, [1, 2, 3]) {
                    (t2, [c[1], c[2], c[3]], o + 1)
                } else if dentro(t1, [0, 1, 2]) {
                    (t1, [c[0], c[1], c[2]], o)
                } else {
                    continue;
                };
                let s = &self.v[fila + x as usize];
                if s.load(Relaxed) >> 32 < o {
                    let inv = 1.0 / (t[0] + t[1] + t[2]);
                    s.fetch_max(o << 32 | self.color(t.map(|t| t * inv), c) as u64, Relaxed);
                }
            }
        }
        true
    }
    /// El color en un punto, dado lo que pesa cada vértice.
    #[inline(always)]
    fn color(&self, [u, v, w]: [f32; 3], [ca, cb, cc]: [u32; 3]) -> u32 {
        if let Some(t) = &self.d.tabla {
            let s = (ca as f32 * u + cb as f32 * v + cc as f32 * w) / (1 << 24) as f32 * (t.len() - 1) as f32;
            let i = (s as usize).min(t.len() - 2);
            let f = s - i as f32;
            let r = [0, 1, 2].map(|k| ((t[i][k] + (t[i + 1][k] - t[i][k]) * f) * 255.0 + 0.5) as u32);
            r[0] | r[1] << 8 | r[2] << 16
        } else {
            let en = |k: u32| ((ca >> k & 255) as f32 * u + (cb >> k & 255) as f32 * v + (cc >> k & 255) as f32 * w + 0.5) as i32 as u32;
            en(0) | en(8) << 8 | en(16) << 16
        }
    }
    /// Tipo 4: cada vértice dice si empieza un triángulo o sigue el anterior.
    fn sueltos(&self, b: &[u8]) {
        let mut s = Vertices::default();
        self.vertices(b, &mut s);
        let v = |k: usize| [s.x[k], s.y[k], s.c[k] as i32];
        let (mut t, mut k, mut o) = ([[0; 3]; 3], 0, 0);
        while k < s.x.len() {
            let f = bits(&b[k * self.paso..], 0, self.d.bits[0]) & 3;
            if f == 0 || o == 0 {
                if k + 2 >= s.x.len() {
                    break;
                }
                t = [v(k), v(k + 1), v(k + 2)];
                k += 3;
            } else {
                t = if f == 1 { [t[1], t[2], v(k)] } else { [t[0], t[2], v(k)] };
                k += 1;
            }
            o += 1;
            self.triangulo(o, t[0], t[1], t[2]);
        }
    }

    #[inline(always)]
    fn triangulo(&self, orden: u64, a: [i32; 3], b: [i32; 3], c: [i32; 3]) {
        let t = |v: i32| (v + FINURA - 1) >> 8;
        let (x0, x1) = (t(a[0].min(b[0]).min(c[0])).max(0), t(a[0].max(b[0]).max(c[0])).min(self.w as i32));
        let (y0, y1) = (t(a[1].min(b[1]).min(c[1])).max(0), t(a[1].max(b[1]).max(c[1])).min(self.h as i32));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let cruz = |p: [i32; 3], q: [i32; 3], x: i64, y: i64| (q[0] as i64 - p[0] as i64) * (y - p[1] as i64) - (q[1] as i64 - p[1] as i64) * (x - p[0] as i64);
        let mut area = cruz(a, b, c[0] as i64, c[1] as i64);
        if area == 0 {
            return;
        }
        let (b, c) = if area < 0 { (c, b) } else { (b, c) };
        area = area.abs();
        // Una muestra justo en un lado es solo de uno de los dos triángulos que lo comparten.
        let borde = |p: [i32; 3], q: [i32; 3]| if q[1] < p[1] || q[1] == p[1] && q[0] > p[0] { 0 } else { 1 };
        let (ba, bb, bc) = (borde(b, c), borde(c, a), borde(a, b));
        let inv = 1.0 / area as f32;
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as i64 * FINURA as i64, y as i64 * FINURA as i64);
                let (u, v, w) = (cruz(b, c, px, py), cruz(c, a, px, py), cruz(a, b, px, py));
                if u < ba || v < bb || w < bc {
                    continue;
                }
                let s = &self.v[y as usize * self.w + x as usize];
                if s.load(Relaxed) >> 32 > orden {
                    continue;
                }
                let (u, v, w) = (u as f32 * inv, v as f32 * inv, w as f32 * inv);
                let color = self.color([u, v, w], [a[2] as u32, b[2] as u32, c[2] as u32]);
                s.fetch_max(orden << 32 | color as u64, Relaxed);
            }
        }
    }
}
