//! Formularios y celdas de patrón dibujados una vez para usarlos muchas.
//!
//! Una textura puede llevar otras dentro. Todas las que necesita una página se reparten entre los hilos por franjas: cada
//! una empieza en cuanto están las que usa.
use crate::contenido::{Contexto, Estado, Forma, Interprete, Matriz, Tramo};
use crate::documento::{Error, Res};
use crate::hilos::{nucleos, paralelo};
use crate::pintor::{preparar_todo, Pintor};
use crate::pintura::Pintura;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Píxeles por pieza que tiene al menos cada franja de una textura.
const FRANJA: usize = 1 << 14;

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
    /// Su lista de dibujo.
    fn lista(&self, cx: &Contexto) -> Res<Tramo> {
        Interprete::de_forma(cx, &self.forma, &self.estado, self.forma.zona(self.paso), self.paso.is_some(), self.sin_color)
    }
    fn preparar(&self, cx: &Contexto) -> Res<()> {
        let hacer = || -> Res<Vec<Nivel>> {
            let cx = cx.de(self.w, self.h);
            let t = self.lista(&cx)?;
            preparar_todo(&t, &cx)?;
            let mut p = Pintor::nuevo(self.w, 0, self.h);
            p.pintar(&t, 0..t.piezas.len());
            Ok(self.reducir(std::mem::take(&mut p.lz.px)))
        };
        let r = self.niveles.get_or_init(|| hacer().map_err(|e| e.0));
        r.as_ref().map(|_| ()).map_err(|e| Error(e.clone()))
    }
    /// Todos los niveles a partir del primero.
    fn reducir(&self, px: Vec<[f32; 4]>) -> Vec<Nivel> {
        let mut v = vec![Nivel { w: self.w, h: self.h, px }];
        while let Some(n) = v.last().unwrap().mitad() {
            v.push(n);
        }
        v
    }
}

/// Una textura que se está haciendo.
struct Nodo {
    tex: Arc<Textura>,
    t: Arc<Tramo>,
    /// Texturas de dentro que faltan por hacer, y las que esperan a esta.
    faltan: usize,
    esperan: Vec<usize>,
    /// Filas de cada franja, la primera sin repartir y las ya pintadas.
    alto: usize,
    siguiente: usize,
    partes: Vec<Vec<[f32; 4]>>,
    pintadas: usize,
    hecha: bool,
}
#[derive(Clone, Copy)]
enum Tarea {
    /// Una pintura suelta de la lista.
    Suelta(usize),
    Interpretar(usize),
    /// Las franjas de una textura. Se queda en la cola hasta que se reparten todas.
    Pintar(usize),
}
#[derive(Default)]
struct Grafo {
    nodos: Vec<Nodo>,
    /// Por la dirección de la textura.
    indice: HashMap<usize, usize>,
    cola: VecDeque<Tarea>,
    /// Tareas y texturas sin acabar.
    vivas: usize,
    /// Hilos esperando a que haya algo en la cola.
    parados: usize,
    error: Option<Error>,
}
impl Grafo {
    /// A cuántos hilos parados les compensa despertar, contando con que el que pregunta sigue trabajando.
    fn hacen_falta(&self) -> usize {
        let cabe = |t: &Tarea| if let Tarea::Pintar(i) = t { self.nodos[*i].partes.len() - self.nodos[*i].siguiente } else { 1 };
        self.cola.iter().map(cabe).sum::<usize>().saturating_sub(1).min(self.parados)
    }
    /// El nodo de una textura que aún no está hecha.
    fn nodo(&mut self, t: &Arc<Textura>) -> Option<usize> {
        let quien = Arc::as_ptr(t) as usize;
        if let Some(&i) = self.indice.get(&quien) {
            return (!self.nodos[i].hecha).then_some(i);
        }
        if t.niveles.get().is_some() {
            return None;
        }
        let i = self.nodos.len();
        self.nodos.push(Nodo { tex: t.clone(), t: Arc::default(), faltan: 0, esperan: Vec::new(), alto: 0, siguiente: 0, partes: Vec::new(), pintadas: 0, hecha: false });
        self.indice.insert(quien, i);
        self.cola.push_back(Tarea::Interpretar(i));
        self.vivas += 1;
        Some(i)
    }
}

/// Prepara unas pinturas, y todo lo que llevan dentro, con todos los núcleos.
pub fn preparar_juntas(pinturas: &[&Pintura], cx: &Contexto) -> Res<()> {
    let mut g = Grafo::default();
    for (i, p) in pinturas.iter().enumerate() {
        match p {
            Pintura::Estampa(e) => drop(g.nodo(&e.textura)),
            _ => {
                g.cola.push_back(Tarea::Suelta(i));
                g.vivas += 1;
            }
        }
    }
    if g.vivas == 0 {
        return Ok(());
    }
    let (g, aviso) = (Mutex::new(g), Condvar::new());
    paralelo(nucleos(), HashMap::new, |pintores, _| {
        let mut k = g.lock().unwrap();
        while k.vivas > 0 && k.error.is_none() {
            let Some(&tarea) = k.cola.front() else {
                k.parados += 1;
                k = aviso.wait(k).unwrap();
                k.parados -= 1;
                continue;
            };
            let r = match tarea {
                Tarea::Suelta(i) => {
                    k.cola.pop_front();
                    drop(k);
                    let r = pinturas[i].preparar(cx);
                    k = g.lock().unwrap();
                    k.vivas -= 1;
                    r
                }
                Tarea::Interpretar(i) => {
                    k.cola.pop_front();
                    let tex = k.nodos[i].tex.clone();
                    drop(k);
                    let r = interpretar(&tex, cx);
                    k = g.lock().unwrap();
                    r.map(|(t, hijas)| {
                        // Con más que pintar, más franjas.
                        let n = (tex.w * tex.h * t.piezas.len().min(64) / FRANJA).clamp(1, nucleos()).min(tex.h);
                        let alto = tex.h.div_ceil(n);
                        for h in &hijas {
                            if let Some(j) = k.nodo(h) {
                                k.nodos[j].esperan.push(i);
                                k.nodos[i].faltan += 1;
                            }
                        }
                        let nodo = &mut k.nodos[i];
                        (nodo.t, nodo.alto) = (Arc::new(t), alto);
                        nodo.partes.resize_with(tex.h.div_ceil(alto), Vec::new);
                        if nodo.faltan == 0 {
                            k.cola.push_back(Tarea::Pintar(i));
                        }
                    })
                }
                Tarea::Pintar(i) => {
                    let nodo = &mut k.nodos[i];
                    let (tex, t, alto, f) = (nodo.tex.clone(), nodo.t.clone(), nodo.alto, nodo.siguiente);
                    nodo.siguiente += 1;
                    if nodo.siguiente == nodo.partes.len() {
                        k.cola.pop_front();
                    }
                    drop(k);
                    let p = pintores.entry((tex.w, alto)).or_insert_with(|| Pintor::nuevo(tex.w, 0, alto));
                    p.mover(f * alto, ((f + 1) * alto).min(tex.h));
                    p.pintar(&t, 0..t.piezas.len());
                    let px = p.lz.sacar();
                    k = g.lock().unwrap();
                    let nodo = &mut k.nodos[i];
                    nodo.partes[f] = px;
                    nodo.pintadas += 1;
                    if nodo.pintadas == nodo.partes.len() {
                        let partes = std::mem::take(&mut nodo.partes);
                        nodo.t = Arc::default();
                        drop(k);
                        let _ = tex.niveles.set(Ok(tex.reducir(partes.concat())));
                        k = g.lock().unwrap();
                        k.nodos[i].hecha = true;
                        for j in std::mem::take(&mut k.nodos[i].esperan) {
                            k.nodos[j].faltan -= 1;
                            if k.nodos[j].faltan == 0 {
                                k.cola.push_back(Tarea::Pintar(j));
                            }
                        }
                        k.vivas -= 1;
                    }
                    Ok(())
                }
            };
            if let Err(e) = r {
                k.error.get_or_insert(e);
            }
            if k.vivas == 0 || k.error.is_some() {
                aviso.notify_all();
            } else {
                (0..k.hacen_falta()).for_each(|_| aviso.notify_one());
            }
        }
    });
    let g = g.into_inner().unwrap();
    g.error.map_or(Ok(()), Err)
}
/// La lista de dibujo de una textura, con todo lo que usa preparado menos las texturas.
fn interpretar(tex: &Textura, cx: &Contexto) -> Res<(Tramo, Vec<Arc<Textura>>)> {
    let cx = cx.de(tex.w, tex.h);
    let t = tex.lista(&cx)?;
    let (mut todas, mut hijas) = (Vec::new(), Vec::new());
    t.todas(&mut todas);
    for p in todas {
        match p {
            Pintura::Estampa(e) => hijas.push(e.textura.clone()),
            p => p.preparar(&cx)?,
        }
    }
    Ok((t, hijas))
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
    pub fn lectura(&self) -> Option<Lectura<'_>> {
        let Some(Ok(v)) = self.textura.niveles.get() else { return None };
        let m = &self.inv;
        let huella = m[0].hypot(m[2]).max(m[1].hypot(m[3]));
        let i = ((huella * 0.5).log2().max(0.0) as usize).min(v.len() - 1);
        let t = &v[i];
        let (kx, ky) = (t.w as f64 / self.textura.w as f64, t.h as f64 / self.textura.h as f64);
        let m = [m[0] * kx, m[1] * ky, m[2] * kx, m[3] * ky, m[4] * kx - 0.5, m[5] * ky - 0.5];
        Some(Lectura { t, m, repite: self.textura.paso.is_some() })
    }
}
/// Una estampa lista para leer por filas.
pub struct Lectura<'a> {
    t: &'a Nivel,
    /// De píxeles de la pantalla a los centros de las muestras.
    m: Matriz,
    repite: bool,
}
/// Todo en coma fija, con 32 bits de fracción: la parte entera sale de un desplazamiento.
const UNO: f64 = 4294967296.0;
impl Lectura<'_> {
    /// Colores premultiplicados.
    pub fn fila(&self, x0: usize, y: usize, sal: &mut [[f32; 4]]) {
        let (t, m) = (self.t, &self.m);
        let (x, y) = (x0 as f64, y as f64);
        let punto = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)]
            .map(|(dx, dy)| [m[0] * (x + dx) + m[2] * (y + dy) + m[4], m[1] * (x + dx) + m[3] * (y + dy) + m[5]]);
        let paso = [(m[0] * UNO) as i64, (m[1] * UNO) as i64];
        if self.repite {
            // Repetida, solo cuenta la posición dentro de una copia.
            let dentro = |v: f64, n: usize| ((v - (v / n as f64).floor() * n as f64) * UNO) as i64;
            let ini = punto.map(|[u, v]| [dentro(u, t.w), dentro(v, t.h)]);
            let (mw, mh) = (t.w - 1, t.h - 1);
            assert!(t.w.is_power_of_two() && t.h.is_power_of_two() && t.px.len() == t.w * t.h);
            if m[1] == 0.0 && m[2] == 0.0 && sal.len() as f64 * m[0].abs() > t.w as f64 {
                return self.recta([ini[0][0], ini[1][0]], paso[0], [ini[0][1], ini[2][1]], sal);
            }
            // La máscara deja los índices dentro.
            unsafe { leer(t, ini, paso, sal, |i| i as usize & mw, |j| j as usize & mh) };
            return;
        }
        let mut ini = punto.map(|p| p.map(|v| (v.clamp(-1e9, 1e9) * UNO) as i64));
        let (mw, mh) = (t.w as i64 - 1, t.h as i64 - 1);
        assert!(mw >= 0 && mh >= 0 && t.px.len() == t.w * t.h);
        // Los píxeles en los que las cuatro lecturas caen enteras dentro. Como todo avanza en línea recta, basta con
        // mirar el primero y el último.
        let n = sal.len();
        let cabe = |k: usize| ini.iter().all(|p| (0..2).all(|e| (0..[mw, mh][e]).contains(&(p[e].wrapping_add(paso[e].wrapping_mul(k as i64)) >> 32))));
        let (mut a, mut b) = (0, n);
        while a < n && !cabe(a) {
            a += 1;
        }
        while b > a && !cabe(b - 1) {
            b -= 1;
        }
        let mut hacer = |sal: &mut [[f32; 4]], dentro: bool| {
            // Los índices están dentro: por el ajuste a los bordes, o porque lo están los de los dos extremos.
            unsafe {
                if dentro {
                    leer(t, ini, paso, sal, |i| i as usize, |j| j as usize)
                } else {
                    leer(t, ini, paso, sal, |i| i.clamp(0, mw) as usize, |j| j.clamp(0, mh) as usize)
                }
            }
            for p in &mut ini {
                (0..2).for_each(|e| p[e] = p[e].wrapping_add(paso[e].wrapping_mul(sal.len() as i64)));
            }
        };
        let (antes, resto) = sal.split_at_mut(a);
        let (medio, despues) = resto.split_at_mut(b - a);
        hacer(antes, false);
        hacer(medio, true);
        hacer(despues, false);
    }
}
impl Lectura<'_> {
    /// Lo mismo que `leer` para una celda que se repite en la fila y no está girada: primero se juntan las filas de la
    /// textura, una sola vez, y luego solo queda leer a lo ancho.
    fn recta(&self, us: [i64; 2], paso: i64, vs: [i64; 2], sal: &mut [[f32; 4]]) {
        let t = self.t;
        // Si una copia ocupa un número entero de píxeles, la fila se repite: se calcula una vez y se copia.
        let ancho = (t.w as i64) << 32;
        let copia = (ancho as f64 / paso.unsigned_abs() as f64).round() as usize;
        let error = (copia as i64).wrapping_mul(paso.abs()).wrapping_sub(ancho).unsigned_abs() as f64 / UNO;
        let n = if copia > 0 && error * (sal.len() as f64 / copia as f64) < 1.0 / 1024.0 { copia.min(sal.len()) } else { sal.len() };
        let mut junta = vec![[0f32; 4]; t.w + 1];
        for v in vs {
            let b = (v >> 32) as usize;
            let f = v as u32 as f32 * (1.0 / UNO as f32);
            for (b, p) in [(b & (t.h - 1), 0.25 * (1.0 - f)), ((b + 1) & (t.h - 1), 0.25 * f)] {
                for (s, c) in junta.iter_mut().zip(&t.px[b * t.w..(b + 1) * t.w]) {
                    (0..4).for_each(|j| s[j] += c[j] * p);
                }
            }
        }
        junta[t.w] = junta[0];
        let [mut u0, mut u1] = us;
        // La máscara deja los índices por debajo de `t.w`, y hay uno más.
        assert!(t.w.is_power_of_two() && junta.len() == t.w + 1);
        for s in &mut sal[..n] {
            *s = unsafe { suma(en_fila(&junta, u0, t.w - 1), en_fila(&junta, u1, t.w - 1)) };
            (u0, u1) = (u0.wrapping_add(paso), u1.wrapping_add(paso));
        }
        let mut hechos = n;
        while hechos < sal.len() {
            let k = hechos.min(sal.len() - hechos);
            sal.copy_within(..k, hechos);
            hechos += k;
        }
    }
}
#[inline(always)]
fn suma(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]]
}
/// De `a` a `b` según `f`.
#[inline(always)]
fn entre(a: [f32; 4], b: [f32; 4], f: f32) -> [f32; 4] {
    [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f, a[3] + (b[3] - a[3]) * f]
}
/// La fracción de una posición en coma fija.
#[inline(always)]
fn fraccion(u: i64) -> f32 {
    ((u as u32) >> 1) as i32 as f32 * (1.0 / 2147483648.0)
}
/// Lee la posición `u` de una fila que se repite y que tiene al menos `mascara + 2` muestras.
#[inline(always)]
unsafe fn en_fila(fila: &[[f32; 4]], u: i64, mascara: usize) -> [f32; 4] {
    let a = (u >> 32) as usize & mascara;
    entre(*fila.get_unchecked(a), *fila.get_unchecked(a + 1), fraccion(u))
}
/// `en_x` y `en_y` tienen que dar índices de dentro para cada posición y la siguiente.
#[inline(always)]
unsafe fn leer(t: &Nivel, mut p: [[i64; 2]; 4], paso: [i64; 2], sal: &mut [[f32; 4]], en_x: impl Fn(i64) -> usize, en_y: impl Fn(i64) -> usize) {
    for s in sal {
        let mut c = [0f32; 4];
        for q in &mut p {
            let [u, v] = *q;
            *q = [u.wrapping_add(paso[0]), v.wrapping_add(paso[1])];
            let (a, b) = (u >> 32, v >> 32);
            let (fu, fv) = (fraccion(u), fraccion(v));
            let (a0, a1, b0, b1) = (en_x(a), en_x(a + 1), en_y(b) * t.w, en_y(b + 1) * t.w);
            let en = |i: usize| {
                debug_assert!(i < t.px.len());
                *t.px.get_unchecked(i)
            };
            c = suma(c, entre(entre(en(b0 + a0), en(b0 + a1), fu), entre(en(b1 + a0), en(b1 + a1), fu), fv));
        }
        *s = c.map(|v| v * 0.25);
    }
}
