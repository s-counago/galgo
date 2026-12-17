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
        let lecturas = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)].map(|(dx, dy)| (ux * dx + uy * dy, vx * dx + vy * dy));
        let repite = self.textura.paso.is_some();
        for (i, s) in sal.iter_mut().enumerate() {
            let (x, y) = ((x0 + i) as f64, y as f64);
            let (u, v) = (ux * x + uy * y + u0, vx * x + vy * y + v0);
            let mut c = [0f32; 4];
            for (du, dv) in lecturas {
                let (u, v) = (u + du, v + dv);
                let (a, b) = (u.floor(), v.floor());
                let (fu, fv) = ((u - a) as f32, (v - b) as f32);
                let (a, b) = (a as i64, b as i64);
                let (a0, a1, b0, b1) = if repite {
                    let en = |i: i64, n: usize| (i & (n as i64 - 1)) as usize;
                    (en(a, t.w), en(a + 1, t.w), en(b, t.h), en(b + 1, t.h))
                } else {
                    let en = |i: i64, n: usize| i.clamp(0, n as i64 - 1) as usize;
                    (en(a, t.w), en(a + 1, t.w), en(b, t.h), en(b + 1, t.h))
                };
                let (p, q) = (&t.px[b0 * t.w..][..t.w], &t.px[b1 * t.w..][..t.w]);
                let (p0, p1, q0, q1) = (p[a0], p[a1], q[a0], q[a1]);
                let k = [(1.0 - fu) * (1.0 - fv), fu * (1.0 - fv), (1.0 - fu) * fv, fu * fv];
                for j in 0..4 {
                    c[j] += p0[j] * k[0] + p1[j] * k[1] + q0[j] * k[2] + q1[j] * k[3];
                }
            }
            let inv = if c[3] > 0.0 { 1.0 / c[3] } else { 0.0 };
            *s = [c[0] * inv, c[1] * inv, c[2] * inv, c[3] * 0.25];
        }
    }
}
