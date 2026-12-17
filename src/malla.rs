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

/// Muestras por lado de cada píxel.
const LADO: usize = 2;
/// Posiciones por muestra.
const FINURA: i32 = 256;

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
    /// La primera muestra que no queda a la izquierda, y lo mismo hacia abajo.
    i: Vec<i32>,
    j: Vec<i32>,
    c: Vec<u32>,
}
impl Vertices {
    fn vaciar(&mut self) {
        self.x.clear();
        self.y.clear();
        self.i.clear();
        self.j.clear();
        self.c.clear();
    }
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
        sal.iter_mut().zip(&v[y * self.w + x0..]).for_each(|(s, v)| *s = v.map(|v| v as f32 * K));
    }
    fn pintar(&self, cx: &Contexto) -> Res<Vec<[u8; 4]>> {
        let Some(d) = self.sombra.malla() else { return Ok(vec![[0; 4]; self.w * self.h]) };
        let (m, s) = (&self.m, (LADO * FINURA as usize) as f64);
        let max = ((1u64 << d.bits[1]) - 1) as f64;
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
            w: self.w * LADO,
            h: self.h * LADO,
            v: (0..self.w * self.h * LADO * LADO).map(|_| AtomicU64::new(0)).collect(),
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
                    t.filas(&b[i * FILAS * fila..((i + 1) * FILAS + 1).min(n) * fila], i * FILAS, &mut mem.filas);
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
                for k in 0..LADO * LADO {
                    let v = t.v[(y * LADO + k / LADO) * t.w + x * LADO + k % LADO].load(Relaxed);
                    if v > 0 {
                        n += 1;
                        (0..3).for_each(|i| c[i] += v as u32 >> (8 * i) & 255);
                    }
                }
                if n > 0 {
                    *s = [(c[0] + n / 2) / n, (c[1] + n / 2) / n, (c[2] + n / 2) / n, n * 255 / (LADO * LADO) as u32].map(|v| v as u8);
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
        self.filas(&b[en(j0)..en(j1)], j0 as usize, &mut mem.filas);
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
                self.filas(&b[(j0 * fila - pos) as usize..(j1 * fila - pos) as usize], j0 as usize, &mut mem.filas);
            }
        });
    }

    fn vertices(&self, b: &[u8], s: &mut Vertices) {
        s.vaciar();
        let [bf, bc, bk] = self.d.bits;
        let m = self.m;
        // Lo que se sale mucho se aplasta: no cabría en las cuentas.
        let mut poner = |x: f32, y: f32, c: u32| {
            let x = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
            let (x, y) = ((x.0 as i32).clamp(-(1 << 28), 1 << 28), (x.1 as i32).clamp(-(1 << 28), 1 << 28));
            s.x.push(x);
            s.y.push(y);
            s.i.push((x + FINURA - 1) >> 8);
            s.j.push((y + FINURA - 1) >> 8);
            s.c.push(c);
        };
        let d = self.d;
        let normal = d.deco[2..].iter().all(|d| *d == [0.0, 1.0]);
        if (bf, bc, bk, d.k) == (0, 16, 8, 3) && normal {
            for v in b.chunks_exact(7) {
                let x = u16::from_be_bytes([v[0], v[1]]);
                let y = u16::from_be_bytes([v[2], v[3]]);
                poner(x as f32, y as f32, v[4] as u32 | (v[5] as u32) << 8 | (v[6] as u32) << 16);
            }
            return;
        }
        let max = ((1u64 << bk) - 1) as f64;
        for v in b.chunks_exact(self.paso) {
            let c = |i: usize| bits(v, bf + 2 * bc + i * bk, bk) as f64 / max;
            let color = if d.tabla.is_some() {
                (c(0) * ((1 << 24) - 1) as f64) as u32 // el parámetro, a falta de buscarlo en la tabla
            } else {
                let mut f = [0f64; 4];
                (0..d.k).for_each(|i| f[i] = d.deco[2 + i][0] + c(i) * (d.deco[2 + i][1] - d.deco[2 + i][0]));
                let r = color(&f[..d.k]).map(|v| (v * 255.0 + 0.5) as u32);
                r[0] | r[1] << 8 | r[2] << 16
            };
            poner(bits(v, bf, bc) as f32, bits(v, bf + bc, bc) as f32, color);
        }
    }

    /// Filas enteras de vértices seguidas, la primera de ellas la `j0`.
    fn filas(&self, b: &[u8], j0: usize, mem: &mut [Vertices; 2]) {
        let n = self.d.columnas;
        let [a, c] = mem;
        let (mut arriba, mut abajo) = (a, c);
        let mut toca = vec![0u8; n - 1];
        for (j, fila) in b.chunks_exact(n * self.paso).enumerate() {
            std::mem::swap(&mut arriba, &mut abajo);
            self.vertices(fila, abajo);
            if j == 0 {
                continue;
            }
            // Un cuadro que no pasa por el centro de ninguna muestra no se ve: son la mayoría si la malla es fina.
            let (ai, bi, aj, bj) = (&arriba.i[..n], &abajo.i[..n], &arriba.j[..n], &abajo.j[..n]);
            for (k, t) in toca.iter_mut().enumerate() {
                let x = (ai[k] ^ ai[k + 1]) | (ai[k] ^ bi[k]) | (ai[k] ^ bi[k + 1]);
                let y = (aj[k] ^ aj[k + 1]) | (aj[k] ^ bj[k]) | (aj[k] ^ bj[k + 1]);
                *t = (x != 0) as u8 & (y != 0) as u8;
            }
            let base = ((j0 + j - 1) * (n - 1)) as u64 * 2;
            for (k, _) in toca.iter().enumerate().filter(|t| *t.1 != 0) {
                let v = |s: &Vertices, k: usize| [s.x[k], s.y[k], s.c[k] as i32];
                let (p, q, r, s) = (v(arriba, k), v(arriba, k + 1), v(abajo, k), v(abajo, k + 1));
                let o = base + 2 * k as u64 + 1;
                self.triangulo(o, p, q, r);
                self.triangulo(o + 1, q, r, s);
            }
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
                let (ca, cb, cc) = (a[2] as u32, b[2] as u32, c[2] as u32);
                let color = if let Some(t) = &self.d.tabla {
                    let s = (ca as f32 * u + cb as f32 * v + cc as f32 * w) / (1 << 24) as f32 * (t.len() - 1) as f32;
                    let i = (s as usize).min(t.len() - 2);
                    let f = s - i as f32;
                    let r = [0, 1, 2].map(|k| ((t[i][k] + (t[i + 1][k] - t[i][k]) * f) * 255.0 + 0.5) as u32);
                    r[0] | r[1] << 8 | r[2] << 16
                } else {
                    let en = |k: u32| ((ca >> k & 255) as f32 * u + (cb >> k & 255) as f32 * v + (cc >> k & 255) as f32 * w + 0.5) as u32;
                    en(0) | en(8) << 8 | en(16) << 16
                };
                s.fetch_max(orden << 32 | color as u64, Relaxed);
            }
        }
    }
}
