//! Trazos tan anchos que su borde puede verse aunque el path caiga fuera de la zona útil. Ahí los puntos ya no están
//! donde deben, así que el contorno se calcula con toda la precisión y se rellena como cualquier otro path.
use super::*;

type P = (f64, f64);

/// De esto en adelante, en píxeles.
const ANCHO: f64 = LEJOS / 4.0;

impl Interprete<'_> {
    /// Empieza a guardar el path en curso con toda su precisión, si no se hacía ya. Lo llama el primer punto lejano.
    pub(super) fn guardar_poli(&mut self) {
        if self.con_poli || self.e.guion.is_some() {
            return;
        }
        self.con_poli = true;
        for i in self.ini..self.t.subs.len() as u32 {
            let (p, cerrado) = sub(&self.t.pts, &self.t.subs, i);
            let p = p.iter().map(|q| (q[0] as f64, q[1] as f64));
            self.poli.extend(p.clone().enumerate().map(|(j, (x, y))| (j == 0, x, y)));
            if let (true, Some((x, y))) = (cerrado, p.clone().next()) {
                self.poli.push((false, x, y));
            }
        }
    }
    /// Los subtrazados `a..b`, para rellenar. Uno abierto se cierra con una recta, que si sus extremos son lejanos hay que
    /// partir como las demás: en ese caso se hace una copia.
    pub(super) fn cerrar_lejanos(&mut self, a: u32, b: u32) -> (u32, u32) {
        let abierto = self.t.subs[a as usize..b as usize].iter().any(|s| s & CERRADO == 0);
        if !abierto || self.poli.iter().filter(|p| p.0).count() != (b - a) as usize {
            return (a, b);
        }
        let poli = std::mem::take(&mut self.poli);
        let (fin, nuevo) = (self.actual, self.t.subs.len() as u32);
        for (i, &(empieza, x, y)) in poli.iter().enumerate() {
            if empieza { self.empezar_suelto(x, y) } else { self.poner_suelto(x, y) }
            if poli.get(i + 1).is_none_or(|p| p.0) {
                let o = poli[..=i].iter().rfind(|p| p.0).unwrap();
                self.poner_suelto(o.1, o.2);
            }
        }
        (self.poli, self.actual) = (poli, fin);
        (nuevo, self.t.subs.len() as u32)
    }
    /// Si el trazo de `a..b` es de esos, los subtrazados de su contorno.
    pub(super) fn contorno_enorme(&mut self, a: u32, b: u32) -> Option<(u32, u32)> {
        let m = self.e.ctm;
        let r = self.e.ancho / 2.0;
        let saliente = r * m[0].hypot(m[1]).hypot(m[2].hypot(m[3])) * self.e.inglete.max(1.5);
        let inicios = self.poli.iter().filter(|p| p.0).count();
        if !self.con_poli || saliente < ANCHO || inicios != (b - a) as usize || self.e.guion.is_some() {
            return None;
        }
        let det = m[0] * m[3] - m[1] * m[2];
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let poli = std::mem::take(&mut self.poli);
        let nuevo = self.t.subs.len() as u32;
        let mut i = 0;
        while i < poli.len() {
            let n = poli[i + 1..].iter().position(|p| p.0).map_or(poli.len(), |k| i + 1 + k);
            let mut p: Vec<P> = poli[i..n].iter().map(|p| (p.1, p.2)).collect();
            p.dedup();
            let cerrado = p.len() > 2 && p[0] == p[p.len() - 1];
            if cerrado {
                p.pop();
            }
            self.contorno_de(&p, cerrado, &m, det, r);
            i = n;
        }
        self.poli = poli;
        Some((nuevo, self.t.subs.len() as u32))
    }
    fn contorno_de(&mut self, p: &[P], cerrado: bool, m: &Matriz, det: f64, r: f64) {
        let n = p.len();
        if n < 2 {
            return;
        }
        let tramos = if cerrado { n } else { n - 1 };
        // Normal unitaria de cada tramo en el espacio del usuario, y cuánto mueve la pantalla.
        let normal = |i: usize| -> P {
            let (a, b) = (p[i], p[(i + 1) % n]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let u = ((dx * m[3] - dy * m[2]) / det, (dy * m[0] - dx * m[1]) / det);
            let l = u.0.hypot(u.1);
            (-u.1 / l, u.0 / l)
        };
        let en = |c: P, v: P| (c.0 + r * (v.0 * m[0] + v.1 * m[2]), c.1 + r * (v.0 * m[1] + v.1 * m[3]));
        for i in 0..tramos {
            let (a, b, v) = (p[i], p[(i + 1) % n], normal(i));
            let w = (-v.0, -v.1);
            self.poligono(&[en(a, v), en(b, v), en(b, w), en(a, w)]);
            if i + 1 < tramos || cerrado {
                self.union_de(b, v, normal((i + 1) % n), &en);
            }
        }
        if cerrado || self.e.tapa == 0 {
            return;
        }
        for (c, v) in [(p[0], normal(0)), (p[n - 1], normal(tramos - 1))].into_iter().zip([1.0, -1.0]).map(|((c, v), s)| (c, (v.0 * s, v.1 * s))) {
            // Hacia fuera, a la izquierda de la normal.
            let f = (-v.1, v.0);
            if self.e.tapa == 2 {
                self.poligono(&[en(c, v), en(c, (v.0 + f.0, v.1 + f.1)), en(c, (f.0 - v.0, f.1 - v.1)), en(c, (-v.0, -v.1))]);
            } else {
                self.abanico(c, v, f, std::f64::consts::PI, &en);
            }
        }
    }
    fn abanico(&mut self, c: P, v: P, f: P, ang: f64, en: &impl Fn(P, P) -> P) {
        let pts: Vec<P> = (0..=200)
            .map(|i| {
                let (s, k) = (ang * i as f64 / 200.0).sin_cos();
                en(c, (v.0 * k + f.0 * s, v.1 * k + f.1 * s))
            })
            .chain([c])
            .collect();
        self.poligono(&pts);
    }
    fn union_de(&mut self, c: P, n0: P, n1: P, en: &impl Fn(P, P) -> P) {
        let (cruz, punto) = (n0.0 * n1.1 - n0.1 * n1.0, n0.0 * n1.0 + n0.1 * n1.1);
        // Por fuera va el lado del que se aparta el giro.
        let s = if cruz <= 0.0 { 1.0 } else { -1.0 };
        let (a, b) = ((s * n0.0, s * n0.1), (s * n1.0, s * n1.1));
        let k = 1.0 + punto;
        if self.e.junta == 1 {
            let f = if cruz <= 0.0 { (a.1, -a.0) } else { (-a.1, a.0) };
            return self.abanico(c, a, f, punto.clamp(-1.0, 1.0).acos(), en);
        }
        if self.e.junta == 0 && 2.0 <= self.e.inglete * self.e.inglete * k {
            self.poligono(&[c, en(c, a), en(c, ((a.0 + b.0) / k, (a.1 + b.1) / k)), en(c, b)]);
        } else {
            self.poligono(&[c, en(c, a), en(c, b)]);
        }
    }
    /// Un subtrazado cerrado, siempre en el mismo sentido: así los que se pisan no se anulan.
    fn poligono(&mut self, p: &[P]) {
        let o = p[0];
        let area: f64 = p.windows(2).map(|q| (q[0].0 - o.0) * (q[1].1 - o.1) - (q[1].0 - o.0) * (q[0].1 - o.1)).sum();
        if !area.is_finite() || area == 0.0 {
            return;
        }
        let q: Vec<P> = if area > 0.0 { p.to_vec() } else { p.iter().rev().copied().collect() };
        self.empezar_suelto(q[0].0, q[0].1);
        q[1..].iter().chain([&q[0]]).for_each(|q| self.poner_suelto(q.0, q.1));
        if let Some(s) = self.t.subs.last_mut() {
            *s |= CERRADO;
        }
    }
}
