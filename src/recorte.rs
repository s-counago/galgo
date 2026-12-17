//! Cobertura de un recorte. Casi toda es todo o nada, así que de cada fila solo se guardan los bordes.
use crate::contenido::{sub, Contorno, Recorte};
use crate::pintor::{arista, cobertura, integrar};

/// A partir de aquí es entero: lo que falta es redondeo.
const ENTERO: f32 = 1.0 - 1e-6;
/// Filas que se calculan de una vez, si el contorno es sencillo.
const ALTO: usize = 32;
const SENCILLO: usize = 256;

/// Fuera de `x0..x1` no pasa nada y en `m0..m1` pasa todo. El resto está en `Tapa::v`, desde `v`.
#[derive(Clone, Copy, Default)]
struct Fila {
    x0: u32,
    m0: u32,
    m1: u32,
    x1: u32,
    v: usize,
}
pub struct Tapa {
    y0: usize,
    filas: Vec<Fila>,
    v: Vec<f32>,
}
impl Tapa {
    fn fila(&self, y: usize) -> Fila {
        y.checked_sub(self.y0).and_then(|f| self.filas.get(f)).copied().unwrap_or_default()
    }
    /// Columnas de la fila `y` por las que pasa algo.
    pub fn limites(&self, y: usize) -> (usize, usize) {
        let f = self.fila(y);
        (f.x0 as usize, f.x1 as usize)
    }
    /// Lo que pasa en un píxel.
    pub fn en(&self, x: usize, y: usize) -> f32 {
        let (f, x) = (self.fila(y), x as u32);
        match x {
            _ if x < f.x0 || x >= f.x1 => 0.0,
            _ if x < f.m0 => self.v[f.v + (x - f.x0) as usize],
            _ if x < f.m1 => 1.0,
            _ => self.v[f.v + (f.m0 - f.x0 + x - f.m1) as usize],
        }
    }
    /// Llama a `f` con lo que pasa en cada píxel de los bordes de `sal`, que empieza en la columna `x0` de la fila `y`.
    /// Lo que quede fuera de los límites no se toca.
    #[inline(always)]
    pub fn bordes<T>(&self, y: usize, x0: usize, sal: &mut [T], f: impl Fn(&mut T, f32)) {
        let k = self.fila(y);
        let mut v = k.v;
        for (a, b) in [(k.x0 as usize, k.m0 as usize), (k.m1 as usize, k.x1 as usize)] {
            let (i, j) = (a.max(x0), b.min(x0 + sal.len()));
            if i < j {
                sal[i - x0..j - x0].iter_mut().zip(&self.v[v + i - a..]).for_each(|(s, &v)| f(s, v));
            }
            v += b - a;
        }
    }
    /// Multiplica una fila de coberturas.
    pub fn aplicar(&self, y: usize, x0: usize, sal: &mut [f32]) {
        let (a, b) = self.limites(y);
        let n = sal.len();
        let (a, b) = (a.clamp(x0, x0 + n) - x0, b.clamp(x0, x0 + n) - x0);
        if a >= b {
            return sal.fill(0.0);
        }
        sal[..a].fill(0.0);
        sal[b..].fill(0.0);
        self.bordes(y, x0, sal, |s, v| *s *= v);
    }
    fn anadir(&mut self, x0: usize, cob: &[f32]) {
        let Some(a) = cob.iter().position(|&v| v > 0.0) else { return self.filas.push(Fila::default()) };
        let b = cob.iter().rposition(|&v| v > 0.0).unwrap() + 1;
        // El tramo entero más largo.
        let (mut m, mut i) = ((a, a), a);
        while i < b {
            if cob[i] < ENTERO {
                i += 1;
                continue;
            }
            let ini = i;
            while i + 8 <= b && cob[i..i + 8].iter().fold(true, |t, &v| t & (v >= ENTERO)) {
                i += 8;
            }
            while i < b && cob[i] >= ENTERO {
                i += 1;
            }
            if i - ini > m.1 - m.0 {
                m = (ini, i);
            }
        }
        let en = |i: usize| (x0 + i) as u32;
        self.filas.push(Fila { x0: en(a), m0: en(m.0), m1: en(m.1), x1: en(b), v: self.v.len() });
        self.v.extend_from_slice(&cob[a..m.0]);
        self.v.extend_from_slice(&cob[m.1..b]);
    }
}

impl Recorte {
    /// La calcula el primero que la necesita, con la de los padres ya multiplicada.
    pub fn tapa(&self) -> &Tapa {
        self.mascara.get_or_init(|| self.calcular())
    }
    fn calcular(&self) -> Tapa {
        let c = self.caja;
        let (w, h) = ((c[2] - c[0]).max(0) as usize, (c[3] - c[1]).max(0) as usize);
        let (x0, y0) = (c[0].max(0) as usize, c[1].max(0) as usize);
        let mut t = Tapa { y0, filas: Vec::with_capacity(h), v: Vec::new() };
        let padre = self.padre.as_ref().filter(|p| p.tiene_mascara()).map(|p| p.tapa());
        let alto = if self.forma.as_ref().is_none_or(|f| f.pts.len() <= SENCILLO) { ALTO.min(h) } else { h };
        let paso = w + 2;
        let mut v = vec![0f32; if self.forma.is_some() { paso * (alto + 1) } else { 0 }];
        let mut cob = vec![1f32; w];
        for f0 in (0..h).step_by(alto.max(1)) {
            let k = alto.min(h - f0);
            if let Some(Contorno { pts, subs, .. }) = &self.forma {
                let o = [c[0] as f32, (c[1] + f0 as i32) as f32];
                for i in 0..subs.len() as u32 {
                    let (p, _) = sub(pts, subs, i);
                    let Some(&u) = p.last() else { continue };
                    let mut a = [u[0] - o[0], u[1] - o[1]];
                    for q in p {
                        let b = [q[0] - o[0], q[1] - o[1]];
                        if a[1] != b[1] && a[1].max(b[1]) > 0.0 && a[1].min(b[1]) < k as f32 {
                            arista(&mut v, paso, w as f32, k as f32, a, b);
                        }
                        a = b;
                    }
                }
            }
            for f in 0..k {
                if let Some(Contorno { par, .. }) = &self.forma {
                    let fila = &mut v[f * paso..(f + 1) * paso];
                    integrar(&mut fila[..w], &mut cob, |s| cobertura(s, *par));
                    fila[w..].fill(0.0);
                } else {
                    cob.fill(1.0);
                }
                if let Some(p) = padre {
                    p.aplicar(y0 + f0 + f, x0, &mut cob);
                }
                t.anadir(x0, &cob);
            }
        }
        t
    }
}
