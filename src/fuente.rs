//! Letras: un lector mínimo de TrueType y la fuente que sustituye a Helvetica cuando el PDF no la incrusta.
use std::sync::OnceLock;

/// Liberation Sans tiene las mismas anchuras que Helvetica. Licencia: fuentes/LICENSE-Liberation.txt.
static LIBERATION: &[u8] = include_bytes!("../fuentes/LiberationSans-Regular.ttf");

#[derive(Clone, Default)]
pub struct Glifo {
    /// Avance, en cuerpos.
    pub avance: f32,
    /// Contornos cerrados ya aplanados, en cuerpos.
    pub contornos: Vec<Vec<[f32; 2]>>,
    /// x0, y0, x1, y1 de la tinta.
    pub caja: [f32; 4],
    /// Superficie pintada, en cuerpos al cuadrado.
    pub tinta: f32,
}

pub struct Fuente {
    /// Uno por código de carácter.
    pub glifos: Vec<Glifo>,
}

/// WinAnsiEncoding de 0x80 a 0x9F; el resto coincide con Unicode. Los códigos sin usar se dibujan como el topo.
const ALTOS: [u16; 32] = [
    0x20AC, 0x2022, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x2022, 0x017D, 0x2022,
    0x2022, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x2022, 0x017E, 0x0178,
];

impl Fuente {
    /// Helvetica con WinAnsiEncoding.
    pub fn helvetica() -> &'static Fuente {
        static F: OnceLock<Fuente> = OnceLock::new();
        F.get_or_init(|| {
            let t = Ttf::abrir(LIBERATION).expect("la fuente incluida es correcta");
            let glifos = (0..256u32)
                .map(|c| {
                    let u = match c {
                        0x80..=0x9F => ALTOS[c as usize - 0x80],
                        c => c as u16,
                    };
                    if u < 32 { Glifo::default() } else { t.glifo(t.indice(u)) }
                })
                .collect();
            Fuente { glifos }
        })
    }
}

struct Ttf {
    d: &'static [u8],
    glyf: usize,
    loca: usize,
    hmtx: usize,
    cmap: usize,
    larga: bool,
    metricas: usize,
    cuerpo: f32,
}

impl Ttf {
    fn u16(&self, p: usize) -> usize {
        self.d.get(p..p + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize)
    }
    fn i16(&self, p: usize) -> i32 {
        self.u16(p) as u16 as i16 as i32
    }
    fn u32(&self, p: usize) -> usize {
        self.u16(p) << 16 | self.u16(p + 2)
    }
    fn abrir(d: &'static [u8]) -> Option<Ttf> {
        let mut t = Ttf { d, glyf: 0, loca: 0, hmtx: 0, cmap: 0, larga: false, metricas: 0, cuerpo: 1.0 };
        let tabla = |n: &[u8]| (0..t.u16(4)).map(|i| 12 + i * 16).find(|&p| d.get(p..p + 4) == Some(n)).map(|p| t.u32(p + 8));
        let (head, hhea, cmap) = (tabla(b"head")?, tabla(b"hhea")?, tabla(b"cmap")?);
        let (glyf, loca, hmtx) = (tabla(b"glyf")?, tabla(b"loca")?, tabla(b"hmtx")?);
        // La subtabla Unicode de Windows, en formato 4.
        let sub = (0..t.u16(cmap + 2)).map(|i| cmap + 4 + i * 8).find(|&p| t.u16(p) == 3 && t.u16(p + 2) == 1)?;
        let sub = cmap + t.u32(sub + 4);
        if t.u16(sub) != 4 {
            return None;
        }
        t = Ttf { glyf, loca, hmtx, cmap: sub, larga: t.u16(head + 50) == 1, metricas: t.u16(hhea + 34), cuerpo: t.u16(head + 18) as f32, d };
        Some(t)
    }
    fn indice(&self, c: u16) -> usize {
        let (p, c) = (self.cmap, c as usize);
        let n = self.u16(p + 6); // el doble del número de tramos
        for i in (0..n).step_by(2) {
            if c <= self.u16(p + 14 + i) {
                let ini = self.u16(p + 16 + n + i);
                if c < ini {
                    return 0;
                }
                let (delta, r) = (self.u16(p + 16 + 2 * n + i), p + 16 + 3 * n + i);
                let g = match self.u16(r) {
                    0 => c,
                    d => match self.u16(r + d + 2 * (c - ini)) {
                        0 => return 0,
                        g => g,
                    },
                };
                return (g + delta) & 0xFFFF;
            }
        }
        0
    }
    fn glifo(&self, g: usize) -> Glifo {
        let mut contornos = Vec::new();
        self.contornos(g, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 0, &mut contornos);
        let (mut tinta, mut caja) = (0.0f32, [f32::MAX, f32::MAX, f32::MIN, f32::MIN]);
        for c in &mut contornos {
            for p in c.iter_mut() {
                *p = [p[0] / self.cuerpo, p[1] / self.cuerpo];
                caja = [caja[0].min(p[0]), caja[1].min(p[1]), caja[2].max(p[0]), caja[3].max(p[1])];
            }
            // Los huecos van en el sentido contrario, así que restan solos.
            tinta += (0..c.len()).map(|i| (c[i], c[(i + 1) % c.len()])).map(|(a, b)| a[0] * b[1] - a[1] * b[0]).sum::<f32>() / 2.0;
        }
        if contornos.is_empty() {
            caja = [0.0; 4];
        }
        Glifo { avance: self.u16(self.hmtx + 4 * g.min(self.metricas - 1)) as f32 / self.cuerpo, contornos, caja, tinta: tinta.abs() }
    }
    fn contornos(&self, g: usize, m: [f32; 6], nivel: u32, sal: &mut Vec<Vec<[f32; 2]>>) {
        let pos = |g: usize| if self.larga { self.u32(self.loca + 4 * g) } else { 2 * self.u16(self.loca + 2 * g) };
        let (a, b) = (pos(g), pos(g + 1));
        if b <= a || nivel > 5 {
            return;
        }
        let mut p = self.glyf + a;
        let n = self.i16(p);
        p += 10;
        if n < 0 {
            // Compuesto: otros glifos, desplazados y quizá escalados.
            loop {
                let (ban, hijo) = (self.u16(p), self.u16(p + 2));
                p += 4;
                let (dx, dy);
                if ban & 1 != 0 {
                    (dx, dy) = (self.i16(p), self.i16(p + 2));
                    p += 4;
                } else {
                    (dx, dy) = ((self.u16(p) >> 8) as u8 as i8 as i32, self.u16(p) as u8 as i8 as i32);
                    p += 2;
                }
                let mut l = [1.0, 0.0, 0.0, 1.0f32];
                let f = |p: usize| self.i16(p) as f32 / 16384.0;
                if ban & 8 != 0 {
                    l = [f(p), 0.0, 0.0, f(p)];
                    p += 2;
                } else if ban & 0x40 != 0 {
                    l = [f(p), 0.0, 0.0, f(p + 2)];
                    p += 4;
                } else if ban & 0x80 != 0 {
                    l = [f(p), f(p + 2), f(p + 4), f(p + 6)];
                    p += 8;
                }
                let (dx, dy) = if ban & 2 != 0 { (dx as f32, dy as f32) } else { (0.0, 0.0) };
                let h = [
                    l[0] * m[0] + l[1] * m[2],
                    l[0] * m[1] + l[1] * m[3],
                    l[2] * m[0] + l[3] * m[2],
                    l[2] * m[1] + l[3] * m[3],
                    dx * m[0] + dy * m[2] + m[4],
                    dx * m[1] + dy * m[3] + m[5],
                ];
                self.contornos(hijo, h, nivel + 1, sal);
                if ban & 0x20 == 0 {
                    return;
                }
            }
        }
        let n = n as usize;
        let fines: Vec<usize> = (0..n).map(|i| self.u16(p + 2 * i)).collect();
        let Some(&ultimo) = fines.last() else { return };
        p += 2 * n;
        p += 2 + self.u16(p);
        let byte = |p: usize| self.d.get(p).copied().unwrap_or(0);
        let mut ban = Vec::with_capacity(ultimo + 1);
        while ban.len() <= ultimo {
            let f = byte(p);
            p += 1;
            ban.push(f);
            if f & 8 != 0 {
                ban.extend(std::iter::repeat_n(f, byte(p) as usize));
                p += 1;
            }
        }
        let mut eje = |corto: u8, igual: u8| -> Vec<f32> {
            let mut v = 0;
            ban[..=ultimo]
                .iter()
                .map(|&f| {
                    if f & corto != 0 {
                        v += if f & igual != 0 { byte(p) as i32 } else { -(byte(p) as i32) };
                        p += 1;
                    } else if f & igual == 0 {
                        v += self.i16(p);
                        p += 2;
                    }
                    v as f32
                })
                .collect()
        };
        let (xs, ys) = (eje(2, 16), eje(4, 32));
        let mut ini = 0;
        for &fin in &fines {
            let k = (fin + 1).saturating_sub(ini);
            let pt = |i: usize| {
                let (x, y) = (xs[ini + i % k], ys[ini + i % k]);
                [x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5]]
            };
            let en = |i: usize| ban[ini + i % k] & 1 != 0;
            let medio = |a: [f32; 2], b: [f32; 2]| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
            if k >= 3 {
                // Se empieza en un punto de la curva, aunque haya que fabricarlo entre dos de control.
                let i0 = (0..k).find(|&i| en(i)).unwrap_or(0);
                let mut act = if en(i0) { pt(i0) } else { medio(pt(i0 + k - 1), pt(i0)) };
                let mut c = vec![act];
                let mut i = if en(i0) { i0 + 1 } else { i0 };
                while i <= i0 + k - usize::from(!en(i0)) {
                    if en(i) {
                        act = pt(i);
                        c.push(act);
                    } else {
                        let (q, f) = (pt(i), if en(i + 1) { pt(i + 1) } else { medio(pt(i), pt(i + 1)) });
                        const PASOS: usize = 6;
                        for s in 1..=PASOS {
                            let t = s as f32 / PASOS as f32;
                            let (a, b, d) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
                            c.push([a * act[0] + b * q[0] + d * f[0], a * act[1] + b * q[1] + d * f[1]]);
                        }
                        act = f;
                        i += usize::from(en(i + 1));
                    }
                    i += 1;
                }
                sal.push(c);
            }
            ini = fin + 1;
        }
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;
    #[test]
    fn metricas_de_helvetica() {
        let f = Fuente::helvetica();
        // Anchuras del AFM de Helvetica, en milésimas.
        for (c, w) in [(' ', 278), ('A', 667), ('i', 222), ('m', 833), ('0', 556), ('-', 333), ('Z', 611), ('W', 944)] {
            assert!((f.glifos[c as usize].avance * 1000.0 - w as f32).abs() < 1.0, "{c}");
        }
        let (i, o, n) = (&f.glifos['I' as usize], &f.glifos['O' as usize], &f.glifos[0xF1]);
        assert!((i.tinta - (i.caja[2] - i.caja[0]) * (i.caja[3] - i.caja[1])).abs() < 1e-3);
        assert!(o.contornos.len() == 2 && o.tinta < 0.5 * (o.caja[2] - o.caja[0]) * (o.caja[3] - o.caja[1]));
        assert!(n.contornos.len() == 2 && n.caja[3] > f.glifos['n' as usize].caja[3]);
        assert!(f.glifos[32].contornos.is_empty());
    }
}
