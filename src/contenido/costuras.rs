//! Figuras que encajan unas con otras. La cobertura de un píxel que se reparten dos tiene que sumar uno, y para eso hay
//! que deshacer aquí dos casos en los que el área por sí sola no basta.
use super::*;

/// Distancia a la que dos bordes son el mismo, en píxeles.
const JUNTO: f64 = 0.03;
/// Cuánto se alarga una figura más allá del borde de su celda.
const DE_MAS: f64 = 1.5;

/// Los bordes de una celda: normal hacia fuera y distancia al origen.
pub(super) type Celda = [[f64; 3]; 4];

pub(super) fn bordes(m: &Matriz, b: [f64; 4]) -> Option<Celda> {
    let p = [(b[0], b[1]), (b[2], b[1]), (b[2], b[3]), (b[0], b[3])].map(|(x, y)| aplicar(m, x, y));
    let mut sal = [[0.0; 3]; 4];
    for i in 0..4 {
        let (a, c, fuera) = (p[i], p[(i + 1) % 4], p[(i + 3) % 4]);
        let (dx, dy) = (c.0 - a.0, c.1 - a.1);
        let l = dx.hypot(dy);
        let n = (dy / l, -dx / l);
        // `fuera` es la esquina anterior: está del lado de dentro de este borde.
        let s = if (fuera.0 - a.0) * n.0 + (fuera.1 - a.1) * n.1 > 0.0 { -1.0 } else { 1.0 };
        sal[i] = [n.0 * s, n.1 * s, (a.0 * n.0 + a.1 * n.1) * s];
    }
    sal.iter().flatten().all(|v| v.is_finite()).then_some(sal)
}

fn area(p: &[[f32; 2]]) -> f64 {
    let o = p[0];
    let v = |q: [f32; 2]| ((q[0] - o[0]) as f64, (q[1] - o[1]) as f64);
    p.windows(2).map(|q| (v(q[0]), v(q[1]))).map(|(a, b)| a.0 * b.1 - a.1 * b.0).sum()
}

/// Si una recta paralela a algún lado de `a` deja a `a` a un lado y a `b` al otro.
fn separa(a: &[[f32; 2]], b: &[[f32; 2]]) -> bool {
    (0..a.len()).any(|i| {
        let (p, q) = (a[i], a[(i + 1) % a.len()]);
        let (dx, dy) = ((q[0] - p[0]) as f64, (q[1] - p[1]) as f64);
        let l = dx.hypot(dy);
        let lejos = |r: &[f32; 2]| ((r[0] - p[0]) as f64 * dy - (r[1] - p[1]) as f64 * dx) / l;
        let rango = |v: &[[f32; 2]]| v.iter().map(lejos).fold((f64::MAX, f64::MIN), |c, d| (c.0.min(d), c.1.max(d)));
        let (u, v) = (rango(a), rango(b));
        l > 0.0 && (u.1 <= v.0 + JUNTO || v.1 <= u.0 + JUNTO)
    })
}

impl Interprete<'_> {
    /// Dos figuras que se tocan pero no se pisan, una en cada sentido, se anularían en los píxeles que comparten. Como
    /// no se pisan, la regla del número de vueltas da lo mismo sea cual sea su sentido: se ponen todas en uno.
    pub(super) fn orientar(&mut self, a: u32, b: u32) -> bool {
        if !(2..=32).contains(&(b - a)) {
            return false;
        }
        let mut v = [0f64; 32];
        for i in a..b {
            let (p, _) = sub(&self.t.pts, &self.t.subs, i);
            if p.len() > 32 {
                return false;
            }
            v[(i - a) as usize] = if p.len() < 3 { 0.0 } else { area(p) };
        }
        let v = &v[..(b - a) as usize];
        if !(v.iter().any(|&s| s > 0.0) && v.iter().any(|&s| s < 0.0)) {
            return false;
        }
        let de = |i: usize| sub(&self.t.pts, &self.t.subs, a + i as u32).0;
        for i in (0..v.len()).filter(|&i| v[i] < 0.0) {
            for j in (0..v.len()).filter(|&j| v[j] > 0.0) {
                if !separa(de(i), de(j)) && !separa(de(j), de(i)) {
                    return false;
                }
            }
        }
        for i in (0..v.len()).filter(|&i| v[i] < 0.0) {
            let en = |i: u32| self.t.subs.get(i as usize).map_or(self.t.pts.len(), |s| (s & !CERRADO) as usize);
            let r = en(a + i as u32)..en(a + i as u32 + 1);
            self.t.pts[r].reverse();
        }
        true
    }

    /// Si un lado de un relleno coincide con el borde de su celda, un píxel del borde se cubriría a medias dos veces: por
    /// el relleno y por el recorte. Se alarga ese lado hacia fuera, y así solo cuenta el recorte.
    pub(super) fn alargar(&mut self, a: u32, b: u32) -> (u32, u32) {
        let Some(celda) = self.celda else { return (a, b) };
        if b <= a || b - a > 64 {
            return (a, b);
        }
        let borde = |p: [f32; 2], q: [f32; 2]| {
            let en = |p: [f32; 2], c: &[f64; 3]| (p[0] as f64 * c[0] + p[1] as f64 * c[1] - c[2]).abs() < JUNTO;
            celda.iter().find(|c| en(p, c) && en(q, c) && (p[0] - q[0]).abs().max((p[1] - q[1]).abs()) > 0.5)
        };
        let nuevo = self.t.subs.len() as u32;
        let mut alguno = false;
        for i in a..b {
            let (p, _) = sub(&self.t.pts, &self.t.subs, i);
            if p.len() > 256 {
                continue;
            }
            let mut v = Vec::with_capacity(p.len() + 8);
            for (j, &p0) in p.iter().enumerate() {
                let p1 = p[(j + 1) % p.len()];
                v.push(p0);
                if let Some(c) = borde(p0, p1).filter(|_| p.len() > 2) {
                    v.extend([p0, p1].map(|p| [p[0] + (c[0] * DE_MAS) as f32, p[1] + (c[1] * DE_MAS) as f32]));
                    alguno = true;
                }
            }
            self.t.subs.push(self.t.pts.len() as u32 | CERRADO);
            self.t.pts.extend(v);
        }
        if !alguno || (b - a) != self.t.subs.len() as u32 - nuevo {
            self.t.pts.truncate(self.t.subs.get(nuevo as usize).map_or(self.t.pts.len(), |s| (s & !CERRADO) as usize));
            self.t.subs.truncate(nuevo as usize);
            return (a, b);
        }
        (nuevo, self.t.subs.len() as u32)
    }

    /// Lo mismo para un trazo: a cada segmento cuyo canto coincide con el borde se le suma otro encima del borde.
    pub(super) fn alargar_trazo(&mut self, a: u32, b: u32) -> (u32, u32) {
        let Some(celda) = self.celda else { return (a, b) };
        if b <= a || b - a > 64 || self.e.guion.is_some() {
            return (a, b);
        }
        let (m, r) = (self.e.ctm, self.e.ancho / 2.0);
        let mut mas: Vec<[[f32; 2]; 2]> = Vec::new();
        for i in a..b {
            let (p, cerrado) = sub(&self.t.pts, &self.t.subs, i);
            if p.len() > 256 || p.len() < 2 {
                continue;
            }
            for j in 0..if cerrado { p.len() } else { p.len() - 1 } {
                let (p0, p1) = (p[j].map(|v| v as f64), p[(j + 1) % p.len()].map(|v| v as f64));
                let l = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
                for c in &celda {
                    let semi = r * (c[0] * m[0] + c[1] * m[1]).hypot(c[0] * m[2] + c[1] * m[3]);
                    let en = |p: [f64; 2]| (p[0] * c[0] + p[1] * c[1] + semi - c[2]).abs() < JUNTO;
                    if semi > DE_MAS && l > 0.5 && en(p0) && en(p1) {
                        // En un marco de esquinas vivas el canto llega más allá de los vértices.
                        let k = if cerrado && self.e.junta == 0 { semi / l } else { 0.0 };
                        let (dx, dy) = ((p1[0] - p0[0]) * k, (p1[1] - p0[1]) * k);
                        let (ox, oy) = (c[0] * DE_MAS, c[1] * DE_MAS);
                        mas.push([[p0[0] - dx + ox, p0[1] - dy + oy], [p1[0] + dx + ox, p1[1] + dy + oy]].map(|p| p.map(|v| v as f32)));
                    }
                }
            }
        }
        if mas.is_empty() {
            return (a, b);
        }
        let nuevo = self.t.subs.len() as u32;
        for i in a..b {
            let (p, cerrado) = sub(&self.t.pts, &self.t.subs, i);
            let p = p.to_vec();
            self.t.subs.push(self.t.pts.len() as u32 | if cerrado { CERRADO } else { 0 });
            self.t.pts.extend(p);
        }
        for s in mas {
            self.t.subs.push(self.t.pts.len() as u32);
            self.t.pts.extend(s);
        }
        (nuevo, self.t.subs.len() as u32)
    }
}
