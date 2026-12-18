//! Funciones (ISO 32000-2, 7.10). Se evalúan por columnas: una lista de valores por cada entrada y cada salida.
use crate::documento::{error, Documento, Res};
use crate::objeto::Obj;
use crate::postscript::Programa;

pub struct Funcion {
    dominio: Vec<[f64; 2]>,
    /// Vacío si no recorta.
    rango: Vec<[f64; 2]>,
    /// Número de salidas.
    pub n: usize,
    tipo: Tipo,
}
enum Tipo {
    Muestreada { lados: Vec<usize>, codi: Vec<[f64; 2]>, deco: Vec<[f64; 2]>, v: Vec<f32> },
    Exponencial { c0: Vec<f64>, c1: Vec<f64>, n: f64 },
    Cosida { f: Vec<Funcion>, limites: Vec<f64>, codi: Vec<[f64; 2]> },
    Programa(Programa),
    /// Varias funciones de una salida cada una.
    Juntas(Vec<Funcion>),
}

fn numeros(doc: &Documento, o: &Obj) -> Res<Vec<f64>> {
    o.lista().unwrap_or(&[]).iter().map(|x| Ok(doc.resolver(x)?.num().unwrap_or(0.0))).collect()
}
fn pares(v: &[f64]) -> Vec<[f64; 2]> {
    v.chunks_exact(2).map(|p| [p[0], p[1]]).collect()
}
fn escalar(x: f64, de: [f64; 2], a: [f64; 2]) -> f64 {
    if de[1] == de[0] { a[0] } else { a[0] + (x - de[0]) * (a[1] - a[0]) / (de[1] - de[0]) }
}
/// Como `clamp`, pero sin quejarse de un intervalo al revés ni dejar pasar un NaN.
fn recortar(x: f64, r: [f64; 2]) -> f64 {
    if x >= r[1] { r[1] } else if x > r[0] { x } else { r[0] }
}

impl Funcion {
    pub fn leer(doc: &Documento, o: &Obj) -> Res<Funcion> {
        Self::leer_prof(doc, o, 0)
    }
    /// Una función, o una lista con una por componente.
    pub fn leer_lista(doc: &Documento, o: &Obj) -> Res<Funcion> {
        let o = doc.resolver(o)?;
        let Some(l) = o.lista() else { return Self::leer(doc, &o) };
        let f = l.iter().map(|o| Self::leer(doc, o)).collect::<Res<Vec<_>>>()?;
        if f.is_empty() || f.iter().any(|g| g.n != 1 || g.entradas() != f[0].entradas()) {
            return error("lista de funciones inválida");
        }
        Ok(Funcion { dominio: f[0].dominio.clone(), rango: Vec::new(), n: f.len(), tipo: Tipo::Juntas(f) })
    }
    fn leer_prof(doc: &Documento, o: &Obj, nivel: u32) -> Res<Funcion> {
        let o = doc.resolver(o)?;
        let Some(d) = o.dic().filter(|_| nivel < 32) else { return error("función inválida") };
        let lista = |k: &str| numeros(doc, &doc.get(d, k)?);
        let (dominio, rango) = (pares(&lista("Domain")?), pares(&lista("Range")?));
        if dominio.is_empty() || dominio.iter().chain(&rango).flatten().any(|v| !v.is_finite()) {
            return error("función sin dominio");
        }
        let (m, n) = (dominio.len(), rango.len());
        let tipo = match doc.get(d, "FunctionType")?.ent() {
            Some(0) => {
                let Obj::Flujo(fl) = &o else { return error("función muestreada sin datos") };
                let lados: Vec<usize> = lista("Size")?.iter().map(|&v| v.clamp(0.0, 1e9) as usize).collect();
                let bits = doc.get(d, "BitsPerSample")?.ent().unwrap_or(0) as usize;
                let total = lados.iter().try_fold(n, |a, &b| a.checked_mul(b)).filter(|&t| t > 0 && t < 1 << 28);
                let (Some(total), true, true, true) = (total, lados.len() == m, m <= 8, matches!(bits, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32)) else {
                    return error("función muestreada inválida");
                };
                let b = doc.datos(fl)?;
                let max = ((1u64 << bits) - 1) as f64;
                let leer = |i: usize| {
                    let mut v = 0u64;
                    let (ini, fin) = (i * bits, (i + 1) * bits);
                    for k in ini / 8..fin.div_ceil(8) {
                        v = v << 8 | b.get(k).copied().unwrap_or(0) as u64;
                    }
                    (v >> (fin.div_ceil(8) * 8 - fin) & ((1 << bits) - 1)) as f64 / max
                };
                let v = (0..total).map(|i| leer(i) as f32).collect();
                let mut codi = pares(&lista("Encode")?);
                if codi.len() != m {
                    codi = lados.iter().map(|&l| [0.0, (l - 1) as f64]).collect();
                }
                let mut deco = pares(&lista("Decode")?);
                if deco.len() != n {
                    deco = rango.clone();
                }
                Tipo::Muestreada { lados, codi, deco, v }
            }
            Some(2) => {
                let (mut c0, mut c1) = (lista("C0")?, lista("C1")?);
                if c0.is_empty() {
                    c0 = vec![0.0];
                }
                if c1.is_empty() {
                    c1 = vec![1.0];
                }
                if c0.len() != c1.len() || m != 1 {
                    return error("función exponencial inválida");
                }
                Tipo::Exponencial { c0, c1, n: doc.get(d, "N")?.num().unwrap_or(1.0) }
            }
            Some(3) => {
                let fs = doc.get(d, "Functions")?;
                let f = fs.lista().unwrap_or(&[]).iter().map(|o| Self::leer_prof(doc, o, nivel + 1)).collect::<Res<Vec<_>>>()?;
                let (limites, codi) = (lista("Bounds")?, pares(&lista("Encode")?));
                if f.is_empty() || m != 1 || limites.len() + 1 != f.len() || codi.len() != f.len() || f.iter().any(|g| g.n != f[0].n || g.entradas() != 1) {
                    return error("función cosida inválida");
                }
                Tipo::Cosida { f, limites, codi }
            }
            Some(4) => {
                let Obj::Flujo(fl) = &o else { return error("función PostScript sin programa") };
                Tipo::Programa(Programa::compilar(&doc.datos(fl)?, m, n)?)
            }
            _ => return error("tipo de función desconocido"),
        };
        let salidas = match &tipo {
            Tipo::Exponencial { c0, .. } => c0.len(),
            Tipo::Cosida { f, .. } => f[0].n,
            _ => n,
        };
        if salidas == 0 || n != 0 && n != salidas {
            return error("función con un rango inválido");
        }
        Ok(Funcion { dominio, rango, n: salidas, tipo })
    }
    pub fn entradas(&self) -> usize {
        self.dominio.len()
    }
    /// La misma, con un dominio más pequeño.
    pub fn con_dominio(mut self, d: [[f64; 2]; 2]) -> Funcion {
        for (a, b) in self.dominio.iter_mut().zip(d) {
            *a = [a[0].max(b[0]), a[1].min(b[1])];
        }
        self
    }
    pub fn dominio(&self) -> &[[f64; 2]] {
        &self.dominio
    }
    /// Si cada punto puede costar mucho.
    pub fn es_cara(&self) -> bool {
        match &self.tipo {
            Tipo::Programa(p) => p.tiene_bucles(),
            Tipo::Cosida { f, .. } | Tipo::Juntas(f) => f.iter().any(|f| f.es_cara()),
            _ => false,
        }
    }
    /// Una función de una variable, en `n` puntos repartidos de `a` a `b`: una fila por punto.
    pub fn tabla(&self, a: f64, b: f64, n: usize) -> Vec<Vec<f64>> {
        let mut s = Vec::new();
        self.evaluar(&[(0..n).map(|i| a + (b - a) * i as f64 / (n - 1) as f64).collect()], &mut s);
        (0..n).map(|i| s.iter().map(|c| c[i]).collect()).collect()
    }

    /// Como `evaluar`, con los puntos por lotes que pide a `siguiente` y entrega según acaban, en cualquier orden. Si es un
    /// programa con bucles, sus carriles pasan de un lote a otro sin esperar.
    pub fn evaluar_lotes(&self, mut siguiente: impl FnMut() -> Option<(usize, Vec<Vec<f64>>)>, mut entregar: impl FnMut(usize, Vec<Vec<f64>>)) {
        let Tipo::Programa(p) = &self.tipo else {
            while let Some((id, ent)) = siguiente() {
                let mut sal = Vec::new();
                self.evaluar(&ent, &mut sal);
                entregar(id, sal);
            }
            return;
        };
        let recortar_ent = |mut ent: Vec<Vec<f64>>| {
            ent.iter_mut().zip(&self.dominio).for_each(|(c, &d)| c.iter_mut().for_each(|x| *x = recortar(*x, d)));
            ent
        };
        p.evaluar_lotes(
            || siguiente().map(|(id, ent)| (id, recortar_ent(ent))),
            |id, mut sal| {
                for (c, &r) in sal.iter_mut().zip(&self.rango) {
                    c.iter_mut().for_each(|v| *v = recortar(*v, r));
                }
                entregar(id, sal)
            },
        );
    }

    /// `ent` tiene una columna por entrada; en `sal` quedan las de salida, con los mismos valores cada una.
    pub fn evaluar(&self, ent: &[Vec<f64>], sal: &mut Vec<Vec<f64>>) {
        debug_assert_eq!(ent.len(), self.entradas());
        let k = ent[0].len();
        let ent: Vec<Vec<f64>> = ent.iter().zip(&self.dominio).map(|(c, &d)| c.iter().map(|&x| recortar(x, d)).collect()).collect();
        sal.resize_with(self.n, Vec::new);
        sal.truncate(self.n);
        sal.iter_mut().for_each(|c| c.resize(k, 0.0));
        match &self.tipo {
            Tipo::Exponencial { c0, c1, n } => {
                for (c, s) in sal.iter_mut().enumerate() {
                    let (a, d) = (c0[c], c1[c] - c0[c]);
                    for (s, &x) in s.iter_mut().zip(&ent[0]) {
                        *s = a + d * if *n == 1.0 { x } else { x.powf(*n) };
                    }
                }
            }
            Tipo::Cosida { f, limites, codi } => {
                let mut grupos: Vec<(Vec<usize>, Vec<f64>)> = vec![Default::default(); f.len()];
                for (i, &x) in ent[0].iter().enumerate() {
                    let j = limites.partition_point(|&l| l <= x);
                    let a = if j == 0 { self.dominio[0][0] } else { limites[j - 1] };
                    let b = if j == limites.len() { self.dominio[0][1] } else { limites[j] };
                    grupos[j].0.push(i);
                    grupos[j].1.push(escalar(x, [a, b], codi[j]));
                }
                let mut s = Vec::new();
                for ((quien, x), f) in grupos.into_iter().zip(f) {
                    if quien.is_empty() {
                        continue;
                    }
                    f.evaluar(&[x], &mut s);
                    for (sal, s) in sal.iter_mut().zip(&s) {
                        quien.iter().zip(s).for_each(|(&i, &v)| sal[i] = v);
                    }
                }
            }
            Tipo::Muestreada { lados, codi, deco, v } => {
                let m = lados.len();
                let mut eje = [(0usize, 0usize, 0f64); 8];
                for i in 0..k {
                    let mut paso = self.n;
                    for e in 0..m {
                        let x = recortar(escalar(ent[e][i], self.dominio[e], codi[e]), [0.0, (lados[e] - 1) as f64]);
                        let a = (x as usize).min(lados[e].saturating_sub(2));
                        eje[e] = (a * paso, if lados[e] > 1 { paso } else { 0 }, x - a as f64);
                        paso *= lados[e];
                    }
                    for (c, s) in sal.iter_mut().enumerate() {
                        let mut t = 0.0;
                        for esquina in 0..1usize << m {
                            let (mut p, mut q) = (1.0, c);
                            for (e, &(a, paso, f)) in eje[..m].iter().enumerate() {
                                let alto = esquina >> e & 1;
                                p *= if alto == 1 { f } else { 1.0 - f };
                                q += a + alto * paso;
                            }
                            if p != 0.0 {
                                t += p * v[q] as f64;
                            }
                        }
                        s[i] = deco[c][0] + t * (deco[c][1] - deco[c][0]);
                    }
                }
            }
            Tipo::Programa(p) => p.evaluar(ent, sal),
            Tipo::Juntas(f) => {
                let mut s = Vec::new();
                for (f, sal) in f.iter().zip(sal.iter_mut()) {
                    f.evaluar(&ent, &mut s);
                    std::mem::swap(sal, &mut s[0]);
                }
            }
        }
        for (c, &r) in sal.iter_mut().zip(&self.rango) {
            c.iter_mut().for_each(|v| *v = recortar(*v, r));
        }
    }
}
