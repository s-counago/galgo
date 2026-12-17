//! Formularios y celdas de patrón dibujados una vez para usarlos muchas.
use crate::contenido::{Contexto, Estado, Forma, Interprete, Matriz};
use crate::documento::{Error, Res};
use crate::pintor::{preparar_todo, Pintor};
use std::sync::{Arc, OnceLock};

/// Píxeles premultiplicados, por filas.
struct Nivel {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

pub struct Textura {
    forma: Arc<Forma>,
    /// Estado con el que empieza.
    estado: Estado,
    /// Si es una celda que se repite, cada cuánto.
    paso: Option<[f64; 2]>,
    w: usize,
    h: usize,
    sin_color: bool,
    /// Cada uno, la mitad que el anterior.
    niveles: OnceLock<Result<Vec<Nivel>, String>>,
}
impl Textura {
    /// `w` y `h` son potencias de dos.
    pub fn nueva(forma: Arc<Forma>, estado: Estado, paso: Option<[f64; 2]>, w: usize, h: usize, sin_color: bool) -> Textura {
        Textura { forma, estado, paso, w, h, sin_color, niveles: OnceLock::new() }
    }
    /// Si sirve para la misma forma, al mismo tamaño, desde otro estado.
    pub fn sirve(&self, e: &Estado, sin_color: bool) -> bool {
        self.sin_color == sin_color && self.estado.igual(e)
    }
    fn preparar(&self, cx: &Contexto) -> Res<()> {
        let hacer = || -> Res<Vec<Nivel>> {
            let (w, h) = (self.w, self.h);
            let cx = cx.de(w, h);
            let t = Interprete::de_forma(&cx, &self.forma, &self.estado, self.forma.zona(self.paso), self.paso.is_some(), self.sin_color)?;
            preparar_todo(&t, &cx)?;
            let mut p = Pintor::nuevo(w, 0, h);
            p.pintar(&t, 0..t.piezas.len());
            let mut v = vec![Nivel { w, h, px: std::mem::take(&mut p.lz.px) }];
            while let Some(n) = v.last().unwrap().mitad() {
                v.push(n);
            }
            Ok(v)
        };
        let r = self.niveles.get_or_init(|| hacer().map_err(|e| e.0));
        r.as_ref().map(|_| ()).map_err(|e| Error(e.clone()))
    }
}
impl Nivel {
    fn mitad(&self) -> Option<Nivel> {
        if self.w == 1 && self.h == 1 {
            return None;
        }
        let (kx, ky) = (2.min(self.w), 2.min(self.h));
        let (w, h) = (self.w / kx, self.h / ky);
        let k = 1.0 / (kx * ky) as f32;
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let mut s = [0f32; 4];
                for j in 0..ky {
                    for p in &self.px[(y * ky + j) * self.w + x * kx..][..kx] {
                        (0..4).for_each(|c| s[c] += p[c]);
                    }
                }
                px.push(s.map(|v| v * k));
            }
        }
        Some(Nivel { w, h, px })
    }
}

/// Una textura puesta en la pantalla.
pub struct Estampa {
    pub textura: Arc<Textura>,
    /// De píxeles de la pantalla a los de la textura.
    pub inv: Matriz,
}
impl Estampa {
    pub fn preparar(&self, cx: &Contexto) -> Res<()> {
        self.textura.preparar(cx)
    }
    /// Cada píxel es la media de cuatro lecturas bilineales, en el nivel en el que mide entre dos y cuatro muestras.
    pub fn fila(&self, x0: usize, y: usize, sal: &mut [[f32; 4]]) {
        let Some(Ok(v)) = self.textura.niveles.get() else { return };
        let m = &self.inv;
        let huella = m[0].hypot(m[2]).max(m[1].hypot(m[3]));
        let i = ((huella * 0.5).log2().max(0.0) as usize).min(v.len() - 1);
        let t = &v[i];
        let (kx, ky) = (t.w as f64 / self.textura.w as f64, t.h as f64 / self.textura.h as f64);
        let (ux, uy, vx, vy) = (m[0] * kx, m[2] * kx, m[1] * ky, m[3] * ky);
        let (u0, v0) = (m[4] * kx - 0.5, m[5] * ky - 0.5);
        // Todo en coma fija, con 32 bits de fracción: la parte entera sale de un desplazamiento.
        const UNO: f64 = 4294967296.0;
        let repite = self.textura.paso.is_some();
        let fija = |v: f64, n: usize| {
            // Repetida, solo cuenta la posición dentro de una copia.
            let v = if repite { v.rem_euclid(n as f64) } else { v.clamp(-1e9, 1e9) };
            (v * UNO) as i64
        };
        let (x, y) = (x0 as f64, y as f64);
        let ini = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)]
            .map(|(dx, dy)| [fija(ux * (x + dx) + uy * (y + dy) + u0, t.w), fija(vx * (x + dx) + vy * (y + dy) + v0, t.h)]);
        let paso = [(ux * UNO) as i64, (vx * UNO) as i64];
        if repite {
            let (mw, mh) = (t.w - 1, t.h - 1);
            leer(t, ini, paso, sal, |i| i as usize & mw, |j| j as usize & mh);
        } else {
            let (mw, mh) = (t.w as i64 - 1, t.h as i64 - 1);
            leer(t, ini, paso, sal, |i| i.clamp(0, mw) as usize, |j| j.clamp(0, mh) as usize);
        }
    }
}
#[inline(always)]
fn leer(t: &Nivel, mut p: [[i64; 2]; 4], paso: [i64; 2], sal: &mut [[f32; 4]], en_x: impl Fn(i64) -> usize, en_y: impl Fn(i64) -> usize) {
    for s in sal {
        let mut c = [0f32; 4];
        for q in &mut p {
            let [u, v] = *q;
            *q = [u.wrapping_add(paso[0]), v.wrapping_add(paso[1])];
            let (a, b) = (u >> 32, v >> 32);
            const K: f32 = 1.0 / 2147483648.0;
            let (fu, fv) = (((u as u32) >> 1) as i32 as f32 * K, ((v as u32) >> 1) as i32 as f32 * K);
            let (a0, a1, b0, b1) = (en_x(a), en_x(a + 1), en_y(b) * t.w, en_y(b + 1) * t.w);
            let (p0, p1, q0, q1) = (&t.px[b0 + a0], &t.px[b0 + a1], &t.px[b1 + a0], &t.px[b1 + a1]);
            for j in 0..4 {
                let (x, y) = (p0[j] + (p1[j] - p0[j]) * fu, q0[j] + (q1[j] - q0[j]) * fu);
                c[j] += x + (y - x) * fv;
            }
        }
        let inv = if c[3] > 0.0 { 1.0 / c[3] } else { 0.0 };
        *s = [c[0] * inv, c[1] * inv, c[2] * inv, c[3] * 0.25];
    }
}
