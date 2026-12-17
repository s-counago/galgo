//! Contenidos dentro de otros: formularios, grupos de transparencia, máscaras suaves y patrones de mosaico.
//!
//! Lo que se anida puede multiplicarse sin límite (5^11 copias en un fichero de 23 KB), así que no se despliega siempre:
//! lo que se ve pequeño y cuesta mucho se dibuja una vez en una textura, al doble de resolución, y se reutiliza. Dentro
//! de una textura pasa lo mismo, y el coste total crece con los niveles y no con las copias.
use super::*;
use crate::malla::Malla;
use crate::pintura::Guardadas;
use crate::sombra::{Degradado, Sombra};
use crate::textura::{Estampa, Textura};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;

const MAX_NIVEL: u32 = 64;
/// Formularios dentro de formularios, contando los que solo se dibujan en texturas.
const MAX_CADENA: usize = 128;
/// Lado en píxeles a partir del cual un grupo no se saca de una textura.
const TEXTURA_GRUPO: f64 = 64.0;
/// Lo mismo, para la celda de un mosaico. Es mayor porque en una textura dos celdas contiguas no dejan costura.
const TEXTURA_CELDA: f64 = 400.0;
/// Bytes de contenido por píxel que hacen que una textura compense.
const COSTE_MINIMO: f64 = 10.0;
/// Píxeles y bytes desplegados a partir de los cuales todo lo que se pueda va en texturas.
const MAX_GASTO: u64 = 1 << 31;

/// Lo que comparten todos los lienzos de una página.
pub struct Comun {
    pub imagenes: Guardadas,
    /// Bytes sin comprimir a partir de los cuales una imagen se reduce sin guardarla.
    pub imagen_enorme: u64,
    formas: Mutex<HashMap<u64, Arc<Forma>>>,
    sombras: Mutex<HashMap<u32, Arc<Sombra>>>,
    mallas: Mutex<Vec<(u32, Arc<Malla>)>>,
    texturas: Mutex<HashMap<(u64, usize, usize), Vec<Arc<Textura>>>>,
    gasto: AtomicU64,
}
impl Default for Comun {
    fn default() -> Self {
        Comun::nuevo(48 << 20)
    }
}
impl Comun {
    pub fn nuevo(imagen_enorme: u64) -> Self {
        Comun {
            imagenes: Default::default(),
            imagen_enorme,
            formas: Default::default(),
            sombras: Default::default(),
            mallas: Default::default(),
            texturas: Default::default(),
            gasto: AtomicU64::new(0),
        }
    }
}

#[derive(Clone, Copy)]
struct Grupo {
    aislado: bool,
    eliminacion: bool,
}

/// Un formulario o la celda de un patrón.
pub struct Forma {
    /// Posición en el fichero: lo identifica.
    pos: u64,
    datos: Vec<u8>,
    n: usize,
    matriz: Matriz,
    bbox: Option<[f64; 4]>,
    recursos: Option<Obj>,
    grupo: Option<Grupo>,
    /// Bytes de contenido que habría que interpretar para desplegarlo entero.
    coste: OnceLock<f64>,
}

pub enum Patron {
    /// Con la matriz ya compuesta hasta la pantalla.
    Sombra { sombra: Arc<Sombra>, r: Option<u32>, m: Matriz },
    Mosaico(Mosaico),
}
pub struct Mosaico {
    forma: Arc<Forma>,
    paso: [f64; 2],
    m: Matriz,
    /// En los que no tienen color propio, el que se les da.
    color: Option<[f32; 3]>,
}

fn numeros(doc: &Documento, d: &Dic, k: &str) -> Res<Vec<f64>> {
    let o = doc.get(d, k)?;
    o.lista().unwrap_or(&[]).iter().map(|x| Ok(doc.resolver(x)?.num().unwrap_or(0.0))).collect()
}
fn matriz(doc: &Documento, d: &Dic) -> Res<Matriz> {
    Ok(numeros(doc, d, "Matrix")?.try_into().unwrap_or(IDENTIDAD))
}
/// Una caja con las esquinas ordenadas.
fn caja(doc: &Documento, d: &Dic, k: &str) -> Res<Option<[f64; 4]>> {
    Ok(match numeros(doc, d, k)?[..] {
        [a, b, c, d] if [a, b, c, d].iter().all(|v| v.is_finite()) => Some([a.min(c), b.min(d), a.max(c), b.max(d)]),
        _ => None,
    })
}
pub fn invertir(m: &Matriz) -> Option<Matriz> {
    let det = m[0] * m[3] - m[1] * m[2];
    let i = [m[3] / det, -m[1] / det, -m[2] / det, m[0] / det, (m[2] * m[5] - m[3] * m[4]) / det, (m[1] * m[4] - m[0] * m[5]) / det];
    i.iter().all(|v| v.is_finite()).then_some(i)
}
/// Caja de una caja transformada.
fn envolver(m: &Matriz, b: [f64; 4]) -> [f64; 4] {
    let p = [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])].map(|(x, y)| aplicar(m, x, y));
    p.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |c, p| [c[0].min(p.0), c[1].min(p.1), c[2].max(p.0), c[3].max(p.1)])
}

impl Contexto<'_> {
    /// El formulario, ya descomprimido.
    fn forma(&self, fl: &Flujo) -> Res<Arc<Forma>> {
        if let Some(f) = self.comun.formas.lock().unwrap().get(&fl.pos) {
            return Ok(f.clone());
        }
        let doc = self.doc;
        let mut datos = doc.datos(fl)?;
        let n = datos.len() + 1;
        datos.resize(n + MARGEN, b' ');
        let g = doc.get(&fl.dic, "Group")?;
        let grupo = match g.dic() {
            Some(d) if doc.get(d, "S")?.es_nombre("Transparency") => {
                let si = |k| Res::Ok(doc.get(d, k)? == Obj::Bool(true));
                Some(Grupo { aislado: si("I")?, eliminacion: si("K")? })
            }
            _ => None,
        };
        let r = doc.get(&fl.dic, "Resources")?;
        let f = Arc::new(Forma {
            pos: fl.pos,
            datos,
            n,
            matriz: matriz(doc, &fl.dic)?,
            bbox: caja(doc, &fl.dic, "BBox")?,
            recursos: r.dic().is_some().then_some(r),
            grupo,
            coste: OnceLock::new(),
        });
        self.comun.formas.lock().unwrap().insert(fl.pos, f.clone());
        Ok(f)
    }
    /// Lo que costaría desplegarlo. Da error si se contiene a sí mismo.
    fn coste(&self, f: &Forma) -> Res<f64> {
        self.coste_de(f, &mut Vec::new())
    }
    fn coste_de(&self, f: &Forma, camino: &mut Vec<u64>) -> Res<f64> {
        if let Some(&c) = f.coste.get() {
            return Ok(c);
        }
        if camino.contains(&f.pos) || camino.len() > MAX_CADENA {
            return error("formularios demasiado anidados");
        }
        camino.push(f.pos);
        let mut total = f.n as f64;
        if let Some(r) = &f.recursos {
            for ((clase, nombre), veces) in menciones(&f.datos[..f.n]) {
                if let Obj::Flujo(fl) = self.doc.resolver(&recurso(self.doc, r, clase, nombre)?)? {
                    if !self.doc.get(&fl.dic, "Subtype")?.es_nombre("Image") {
                        total += veces * self.coste_de(&*self.forma(&fl)?, camino)?;
                    }
                }
            }
        }
        camino.pop();
        Ok(*f.coste.get_or_init(|| total))
    }
    fn textura(&self, f: &Arc<Forma>, e: &Estado, paso: Option<[f64; 2]>, w: usize, h: usize, sin_color: bool) -> Arc<Textura> {
        let mut g = self.comun.texturas.lock().unwrap();
        let v = g.entry((f.pos, w, h)).or_default();
        if let Some(t) = v.iter().find(|t| t.sirve(e, sin_color)) {
            return t.clone();
        }
        let t = Arc::new(Textura::nueva(f.clone(), e.clone(), paso, w, h, sin_color));
        v.push(t.clone());
        t
    }
}

/// Formularios y patrones que un contenido usa, y cuántas veces.
fn menciones(b: &[u8]) -> HashMap<(&'static str, &[u8]), f64> {
    let mut v = HashMap::new();
    for i in 1..b.len().saturating_sub(2) {
        let clase = match &b[i..] {
            [b'D', b'o', ..] if CLASE[b[i + 2] as usize] != LETRA => "XObject",
            [b's', b'c', b'n', ..] | [b'S', b'C', b'N', ..] => "Pattern",
            _ => continue,
        };
        let Some(fin) = b[..i].iter().rposition(|&c| !es_blanco(c)) else { continue };
        let Some(ini) = b[..=fin].iter().rposition(|&c| CLASE[c as usize] == DELIM || es_blanco(c)) else { continue };
        if b[ini] == b'/' {
            *v.entry((clase, &b[ini + 1..=fin])).or_insert(0.0) += 1.0;
        }
    }
    v
}

impl Estado {
    /// Si da lo mismo pintar desde uno que desde otro.
    pub fn igual(&self, o: &Estado) -> bool {
        self.vale(o, her::TODO) && (self.relleno, self.trazo, self.ancho) == (o.relleno, o.trazo, o.ancho)
    }
    /// Como empieza un grupo: la opacidad, la mezcla y la máscara son cosa de quien lo funde.
    fn de_grupo(&mut self) {
        (self.alfa_r, self.alfa_t, self.mezcla, self.mascara) = (1.0, 1.0, Modo::Normal, None);
    }
}

impl<'a> Interprete<'a> {
    pub(super) fn olvidar_indices(&mut self) {
        (self.estilo, self.idx_recorte, self.idx_efecto) = (None, None, None);
    }
    /// Un path a medias alrededor de un Do o de un sh no es válido: se pierde.
    pub(super) fn perder_path(&mut self) {
        let n = self.t.subs.len() as u32;
        if self.primero.is_none() {
            let p = self.t.piezas.len();
            self.primero = Some(Primero { subs: self.ini..n, piezas: p..p, indivisible: false });
        }
        self.olvidar_path();
    }
    fn caja_actual(&self) -> [i32; 4] {
        self.e.recorte.as_ref().map_or([0, 0, self.cx.w as i32, self.cx.h as i32], |r| r.caja)
    }
    /// Lo que se puede ver de una caja. Vacía si el primer lado no es menor que el segundo.
    fn visible(&self, m: &Matriz, b: [f64; 4]) -> [i32; 4] {
        let (p, b) = (self.caja_actual(), envolver(m, b));
        [p[0].max(b[0].floor() as i32), p[1].max(b[1].floor() as i32), p[2].min(b[2].ceil() as i32), p[3].min(b[3].ceil() as i32)]
    }
    /// Deja la matriz en `m` y recorta a la caja `b`.
    fn recortar_a(&mut self, m: &Matriz, b: Option<[f64; 4]>) {
        self.e.ctm = *m;
        if let Some([x0, y0, x1, y1]) = b {
            self.rectangulo(x0, y0, x1 - x0, y1 - y0);
            self.e.recorta = Some(false);
            self.pintar(None, false);
        }
    }
    /// Número de vueltas de los subtrazados `a..b` en toda la caja `c`, si ningún borde pasa por ella.
    pub(super) fn sin_borde(&self, a: u32, b: u32, c: [i32; 4]) -> Option<i32> {
        if b - a > 8 {
            return None;
        }
        let c = c.map(|v| v as f64);
        let mut n = 0;
        for i in a..b {
            let (p, _) = sub(&self.t.pts, &self.t.subs, i);
            if p.len() > 16 {
                return None;
            }
            let mut u = p[p.len() - 1].map(|v| v as f64);
            for q in p {
                let v = q.map(|v| v as f64);
                let lado = |p: [f64; 2]| [p[0] <= c[0], p[1] <= c[1], p[0] >= c[2], p[1] >= c[3]];
                let (lu, lv) = (lado(u), lado(v));
                if !(0..4).any(|k| lu[k] && lv[k]) {
                    // Las cuatro esquinas tienen que quedar al mismo lado de la recta.
                    let s = [(c[0], c[1]), (c[2], c[1]), (c[0], c[3]), (c[2], c[3])].map(|(x, y)| (v[0] - u[0]) * (y - u[1]) - (v[1] - u[1]) * (x - u[0]));
                    if !(s.iter().all(|&s| s >= 0.0) || s.iter().all(|&s| s <= 0.0)) {
                        return None;
                    }
                }
                let (x, y) = ((c[0] + c[2]) / 2.0, (c[1] + c[3]) / 2.0);
                if (u[1] <= y) != (v[1] <= y) && u[0] + (y - u[1]) * (v[0] - u[0]) / (v[1] - u[1]) > x {
                    n += if v[1] > u[1] { 1 } else { -1 };
                }
                u = v;
            }
        }
        Some(n)
    }

    /// Ejecuta el contenido de `f` desde el estado actual con la matriz `m`, y vuelve a como estaba.
    fn ejecutar_forma(&mut self, f: &Forma, m: &Matriz) -> Res<()> {
        if self.nivel > MAX_NIVEL {
            return error("formularios demasiado anidados");
        }
        let guardado = (self.e.clone(), self.recursos.clone(), self.nombre, self.base);
        let (arreglo, letras) = (std::mem::take(&mut self.arreglo), std::mem::take(&mut self.letras));
        let vista = std::mem::take(&mut self.fuente_vista);
        let pila = self.pila.len();
        (self.e.ctm, self.base, self.e.recorta, self.nombre) = (*m, *m, None, (0, 0));
        if let Some(r) = &f.recursos {
            self.recursos = r.clone();
        }
        self.olvidar_path();
        self.olvidar_indices();
        self.nn = 0;
        self.nivel += 1;
        let r = self.ejecutar(&f.datos, f.n, true);
        self.nivel -= 1;
        self.pila.truncate(pila);
        (self.e, self.recursos, self.nombre, self.base) = guardado;
        (self.arreglo, self.letras, self.fuente_vista) = (arreglo, letras, vista);
        self.olvidar_path();
        self.olvidar_indices();
        r.map(|_| ())
    }

    // -------------------------------------------------------------------------------------- grupos

    pub(super) fn efecto_actual(&mut self) -> u32 {
        if let Some(i) = self.idx_efecto {
            return i;
        }
        let mut i = 0;
        if self.e.mezcla != Modo::Normal || self.e.mascara.is_some() {
            self.t.efectos.push(Efecto { modo: self.e.mezcla, mascara: self.e.mascara.clone() });
            i = self.t.efectos.len() as u32;
        }
        self.idx_efecto = Some(i);
        i
    }
    /// Lo que venga a partir de aquí se funde como un todo con el estado actual. El estado queda como al empezar un
    /// grupo: el recorte se aplica al fundirlo, y dentro solo importa su caja.
    fn abrir_grupo(&mut self) -> usize {
        let (recorte, efecto) = (self.recorte_actual(), self.efecto_actual());
        let color = [0.0, 0.0, 0.0, self.e.alfa_r];
        self.t.piezas.push(Pieza { tipo: Tipo::Nada, her: 0, a: 0, b: 0, color, estilo: 0, recorte, pintura: 0, efecto });
        self.solo_la_caja();
        self.e.de_grupo();
        self.idx_efecto = None;
        self.t.piezas.len() - 1
    }
    fn solo_la_caja(&mut self) {
        if self.e.recorte.as_ref().is_some_and(|r| r.tiene_mascara()) {
            self.e.recorte = Some(Arc::new(Recorte { caja: self.caja_actual(), forma: None, padre: None, mascara: OnceLock::new() }));
            self.idx_recorte = None;
        }
    }
    fn cerrar_grupo(&mut self, i: usize, g: Grupo) -> Res<()> {
        let n = self.t.piezas.len();
        let (mut mezcla, mut hijos, mut j) = (false, 0, i + 1);
        while j < n {
            let p = &self.t.piezas[j];
            mezcla |= p.efecto != 0 && self.t.efectos[p.efecto as usize - 1].modo != Modo::Normal;
            hijos += (p.tipo != Tipo::Nada) as u32;
            j = if p.tipo == Tipo::Grupo { p.b as usize } else { j + 1 };
        }
        if mezcla && !g.aislado {
            return error("Galgo todavía no mezcla dentro de un grupo sin aislar");
        }
        if g.eliminacion && hijos > 1 {
            return error("Galgo todavía no conoce los grupos de eliminación");
        }
        let p = &self.t.piezas[i];
        let recorta = p.recorte > 0 && self.t.recortes[p.recorte as usize - 1].tiene_mascara();
        // Poner encima es asociativo: si no hay nada más, el grupo sobra.
        if hijos > 0 && (mezcla || recorta || p.efecto != 0 || p.color[3] != 1.0) {
            let p = &mut self.t.piezas[i];
            (p.tipo, p.a, p.b) = (Tipo::Grupo, i as u32 + 1, n as u32);
        }
        Ok(())
    }

    pub(super) fn forma(&mut self, fl: &Flujo) -> Res<()> {
        let f = self.cx.forma(fl)?;
        let m = componer(&f.matriz, &self.e.ctm);
        self.perder_path();
        if let Some(b) = f.bbox {
            let v = self.visible(&m, b);
            if v[0] >= v[2] || v[1] >= v[3] {
                return Ok(());
            }
        }
        let trivial = self.e.alfa_r == 1.0 && self.e.mezcla == Modo::Normal && self.e.mascara.is_none();
        // Sin aislar y sin nada que aplicarle, un grupo es lo mismo que su contenido.
        let grupo = f.grupo.filter(|g| g.aislado || g.eliminacion || !trivial);
        if let (Some(_), Some(b), Some(_)) = (grupo, f.bbox, &f.recursos) {
            if self.con_textura(&f, &m, b)? {
                return Ok(());
            }
        }
        let e = self.e.clone();
        self.recortar_a(&m, f.bbox);
        let i = grupo.map(|g| (self.abrir_grupo(), g));
        self.ejecutar_forma(&f, &m)?;
        if let Some((i, g)) = i {
            self.cerrar_grupo(i, g)?;
        }
        self.e = e;
        self.e.recorta = None;
        self.olvidar_indices();
        Ok(())
    }

    // ------------------------------------------------------------------------------------ texturas

    /// Anota lo que cuesta desplegar algo y dice si ya es demasiado.
    fn gastar(&self, sx: f64, sy: f64, f: &Forma) -> bool {
        let g = sx.min(4096.0) * sy.min(4096.0) + f.n as f64;
        self.cx.comun.gasto.fetch_add(g as u64, Relaxed) > MAX_GASTO
    }
    /// Pinta el grupo con una textura, si compensa.
    fn con_textura(&mut self, f: &Arc<Forma>, m: &Matriz, b: [f64; 4]) -> Res<bool> {
        let (sx, sy) = ((b[2] - b[0]) * m[0].hypot(m[1]), (b[3] - b[1]) * m[2].hypot(m[3]));
        let lado = sx.max(sy);
        if !(lado > 0.0 && lado < 1e9) {
            return Ok(false);
        }
        let menudo = lado <= TEXTURA_GRUPO && self.cx.coste(f)? >= COSTE_MINIMO * (sx * sy).max(1.0);
        if !menudo && !(self.gastar(sx, sy, f) && lado <= 1024.0) {
            return Ok(false);
        }
        self.cx.coste(f)?;
        if self.e.her != 0 {
            // Puede heredar algo que aún no se sabe.
            self.perdido = true;
            return Ok(true);
        }
        let mut e = self.e.clone();
        e.de_grupo();
        self.estampar(f, e, m, b, (sx, sy), None, false, Tipo::Relleno, None);
        Ok(true)
    }
    /// Una pieza pintada con la textura de `f`. Sin `path`, la caja `b`.
    #[allow(clippy::too_many_arguments)]
    fn estampar(&mut self, f: &Arc<Forma>, mut e: Estado, m: &Matriz, b: [f64; 4], lados: (f64, f64), paso: Option<[f64; 2]>, sin_color: bool, tipo: Tipo, path: Option<(u32, u32)>) {
        (e.ctm, e.recorte, e.recorta, e.tm, e.tlm) = (IDENTIDAD, None, None, IDENTIDAD, IDENTIDAD);
        // La misma finura en los dos ejes: al menos dos muestras por píxel y 32 en el lado corto, si el largo lo permite.
        let finura = (32.0 / lados.0.min(lados.1)).max(2.0).min(1024.0 / lados.0.max(lados.1));
        let lado = |s: f64| ((finura * s).clamp(1.0, 1024.0).ceil() as usize).next_power_of_two();
        let (w, h) = (lado(lados.0), lado(lados.1));
        // De la pantalla a la textura.
        let Some(inv) = invertir(m) else { return };
        let z = [w as f64 / (b[2] - b[0]), h as f64 / (b[3] - b[1])];
        let inv = componer(&inv, &[z[0], 0.0, 0.0, z[1], -b[0] * z[0], -b[1] * z[1]]);
        let t = self.cx.textura(f, &e, paso, w, h, sin_color);
        let (a, c) = path.unwrap_or_else(|| {
            let a = self.t.subs.len() as u32;
            self.ini = a;
            for (i, (x, y)) in [(b[0], b[1]), (b[2], b[1]), (b[2], b[3]), (b[0], b[3])].into_iter().enumerate() {
                let (x, y) = aplicar(m, x, y);
                if i == 0 { self.empezar(x, y) } else { self.poner(x, y) }
            }
            self.cerrar();
            (a, a + 1)
        });
        self.pieza_pintada(tipo, a, c, Pintura::Estampa(Estampa { textura: t, inv }));
        if path.is_none() {
            self.olvidar_path();
        }
    }
    pub(super) fn pieza_pintada(&mut self, tipo: Tipo, a: u32, b: u32, p: Pintura) {
        self.pieza_lisa(tipo, a, b);
        self.t.pinturas.push(Arc::new(p));
        self.t.piezas.last_mut().unwrap().pintura = self.t.pinturas.len() as u32;
    }
    /// Lista de dibujo de una textura de `cx.w` por `cx.h` con la zona `z` de `f`. Si se repite, con todas las copias que
    /// la pisan.
    pub fn de_forma(cx: &'a Contexto<'a>, f: &Forma, e: &Estado, z: [f64; 4], repite: bool, sin_color: bool) -> Res<Tramo> {
        let s = [cx.w as f64 / (z[2] - z[0]), cx.h as f64 / (z[3] - z[1])];
        let m = [s[0], 0.0, 0.0, s[1], -z[0] * s[0], -z[1] * s[1]];
        let mut i = Self::nuevo(cx, e.clone(), Vec::new(), Previo::default());
        i.sin_color = sin_color;
        let b = f.bbox.unwrap_or(z);
        let paso = [z[2] - z[0], z[3] - z[1]];
        let (cx_, cy) = if repite { (copias(z[0], z[2], b[0], b[2], paso[0]), copias(z[1], z[3], b[1], b[3], paso[1])) } else { (0..1, 0..1) };
        if (cx_.end - cx_.start) * (cy.end - cy.start) > 4096 {
            return error("patrón con demasiadas celdas superpuestas");
        }
        for y in cy {
            for x in cx_.clone() {
                let m = componer(&[1.0, 0.0, 0.0, 1.0, x as f64 * paso[0], y as f64 * paso[1]], &m);
                i.e = e.clone();
                i.recortar_a(&m, f.bbox);
                i.ejecutar_forma(f, &m)?;
            }
        }
        if i.t.mezcla() && f.grupo.is_some_and(|g| !g.aislado) {
            return error("Galgo todavía no mezcla dentro de un grupo sin aislar");
        }
        Ok(i.t)
    }

    // ------------------------------------------------------------------------------------ máscaras

    pub(super) fn mascara_suave(&mut self, d: &Dic) -> Res<Mascara> {
        let doc = self.cx.doc;
        let Obj::Flujo(g) = doc.get(d, "G")? else { return error("máscara suave sin grupo") };
        let f = self.cx.forma(&g)?;
        let m = componer(&f.matriz, &self.e.ctm);
        let mut i = Interprete::nuevo(self.cx, Estado::inicial(m), Vec::new(), Previo::default());
        i.recursos = self.recursos.clone();
        i.nivel = self.nivel + 1;
        i.recortar_a(&m, f.bbox);
        i.ejecutar_forma(&f, &m)?;
        let luminosidad = doc.get(d, "S")?.es_nombre("Luminosity");
        let bc: Vec<f32> = numeros(doc, d, "BC")?.iter().map(|&v| v as f32).collect();
        let traslado = match doc.get(d, "TR")? {
            o if o.dic().is_some() => {
                let f = crate::funcion::Funcion::leer(doc, &o)?;
                if f.entradas() != 1 {
                    return error("función de transferencia inválida");
                }
                Some(f.tabla(0.0, 1.0, 256).iter().map(|v| v[0].clamp(0.0, 1.0) as f32).collect())
            }
            _ => None,
        };
        Ok(Mascara { tramo: i.t, luminosidad, fondo: crate::pintor::luminosidad(a_rgb(&bc)), traslado })
    }

    // ---------------------------------------------------------------------------- patrones y sombras

    pub(super) fn espacio_de_patrones(&mut self, trazo: bool, n: u8) {
        if trazo {
            (self.e.comp_t, self.e.trazo, self.e.patron_t) = (n, [0.0; 3], None);
            self.e.her &= !(her::ESPACIO_T | her::TRAZO);
        } else {
            (self.e.comp_r, self.e.relleno, self.e.patron_r) = (n, [0.0; 3], None);
            self.e.her &= !(her::ESPACIO_R | her::RELLENO);
        }
    }
    /// scn con un patrón. `color` es el que se da a los que no lo tienen propio.
    pub(super) fn patron(&mut self, trazo: bool, b: &[u8], color: &[f64]) -> Res<()> {
        if self.sin_color {
            return Ok(());
        }
        let doc = self.cx.doc;
        let o = self.recurso("Pattern", &b[self.nombre.0..self.nombre.1])?;
        let Some(d) = o.dic() else { return error("patrón inexistente") };
        let m = componer(&matriz(doc, d)?, &self.base);
        let p = match &o {
            Obj::Flujo(fl) => {
                let forma = self.cx.forma(fl)?;
                self.cx.coste(&forma)?; // que no se contenga a sí mismo
                let paso = [doc.get(d, "XStep")?.num().unwrap_or(0.0).abs(), doc.get(d, "YStep")?.num().unwrap_or(0.0).abs()];
                if !(forma.bbox.is_some() && paso.iter().all(|p| *p > 0.0 && p.is_finite())) {
                    return error("patrón de mosaico inválido");
                }
                let propio = doc.get(d, "PaintType")?.ent() != Some(2);
                let c: Vec<f32> = color.iter().map(|&v| v as f32).collect();
                Patron::Mosaico(Mosaico { forma, paso, m, color: (!propio).then(|| a_rgb(&c)) })
            }
            _ => {
                let (sombra, r) = self.sombra(d.get("Shading"))?;
                Patron::Sombra { sombra, r, m }
            }
        };
        let p = Some(Arc::new(p));
        if trazo {
            self.e.patron_t = p;
            self.e.her &= !her::TRAZO;
        } else {
            self.e.patron_r = p;
            self.e.her &= !her::RELLENO;
        }
        Ok(())
    }
    fn sombra(&self, o: &Obj) -> Res<(Arc<Sombra>, Option<u32>)> {
        let r = if let Obj::Ref(r) = o { Some(*r) } else { None };
        if let Some(s) = r.and_then(|r| self.cx.comun.sombras.lock().unwrap().get(&r).cloned()) {
            return Ok((s, r));
        }
        let s = Arc::new(Sombra::leer(self.cx.doc, o)?);
        if let Some(r) = r {
            self.cx.comun.sombras.lock().unwrap().insert(r, s.clone());
        }
        Ok((s, r))
    }
    fn pintura_de_sombra(&self, s: &Arc<Sombra>, r: Option<u32>, m: &Matriz, patron: bool) -> Option<Pintura> {
        let inv = invertir(m)?;
        let malla = s.malla().map(|_| {
            let mut g = self.cx.comun.mallas.lock().unwrap();
            let ya = g.iter().find(|(q, a)| Some(*q) == r && a.sirve(m, self.cx.w, self.cx.h)).map(|g| g.1.clone());
            ya.unwrap_or_else(|| {
                let a = Arc::new(Malla::nueva(s.clone(), *m, self.cx.w, self.cx.h));
                if let Some(r) = r {
                    g.push((r, a.clone()));
                }
                a
            })
        });
        Some(Pintura::Degradado(Degradado::nuevo(s.clone(), inv, patron, malla)))
    }
    pub(super) fn sombreado(&mut self, b: &[u8]) -> Res<()> {
        let o = recurso(self.cx.doc, &self.recursos, "Shading", &b[self.nombre.0..self.nombre.1])?;
        let (s, r) = self.sombra(&o)?;
        self.perder_path();
        let m = self.e.ctm;
        let Some(p) = self.pintura_de_sombra(&s, r, &m, false) else { return Ok(()) };
        let a = self.ini;
        match s.bbox {
            Some([x0, y0, x1, y1]) => self.rectangulo(x0, y0, x1 - x0, y1 - y0),
            None => {
                let c = self.caja_actual().map(|v| v as f64);
                self.empezar(c[0], c[1]);
                self.poner(c[2], c[1]);
                self.poner(c[2], c[3]);
                self.poner(c[0], c[3]);
                self.cerrar();
            }
        }
        self.pieza_pintada(Tipo::Relleno, a, a + 1, p);
        self.olvidar_path();
        Ok(())
    }

    pub(super) fn pieza_con_patron(&mut self, p: &Patron, tipo: Tipo, a: u32, b: u32) -> Res<()> {
        if a == b {
            return Ok(());
        }
        match p {
            Patron::Sombra { sombra, r, m } => {
                if let Some(p) = self.pintura_de_sombra(sombra, *r, m, true) {
                    self.pieza_pintada(tipo, a, b, p);
                }
                Ok(())
            }
            Patron::Mosaico(q) => self.mosaico(q, tipo, a, b),
        }
    }
    fn mosaico(&mut self, q: &Mosaico, tipo: Tipo, a: u32, b: u32) -> Res<()> {
        let mut v = self.caja_actual();
        if tipo != Tipo::Trazo {
            let en = |i: u32| self.t.subs.get(i as usize).map_or(self.t.pts.len(), |s| (s & !CERRADO) as usize);
            let c = self.t.pts[en(a)..en(b)].iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |c, p| [c[0].min(p[0]), c[1].min(p[1]), c[2].max(p[0]), c[3].max(p[1])]);
            v = [v[0].max(c[0].floor() as i32), v[1].max(c[1].floor() as i32), v[2].min(c[2].ceil() as i32), v[3].min(c[3].ceil() as i32)];
        }
        let (Some(inv), Some(bb)) = (invertir(&q.m), q.forma.bbox) else { return Ok(()) };
        if v[0] >= v[2] || v[1] >= v[3] {
            return Ok(());
        }
        let m = &q.m;
        let (sx, sy) = (q.paso[0] * m[0].hypot(m[1]), q.paso[1] * m[2].hypot(m[3]));
        let mut e = Estado::inicial(IDENTIDAD);
        if let Some(c) = q.color {
            (e.relleno, e.trazo) = (c, c);
        }
        let sin_color = q.color.is_some();
        // Las celdas que se ven.
        let z = envolver(&inv, v.map(|v| v as f64));
        let (cx, cy) = (copias(z[0], z[2], bb[0], bb[2], q.paso[0]), copias(z[1], z[3], bb[1], bb[3], q.paso[1]));
        let n = (cx.end - cx.start).saturating_mul(cy.end - cy.start);
        if tipo == Tipo::Trazo || sx.min(sy) <= TEXTURA_CELDA || n > 4096 || self.gastar(sx, sy, &q.forma) {
            let z = [bb[0], bb[1], bb[0] + q.paso[0], bb[1] + q.paso[1]];
            self.estampar(&q.forma, e, m, z, (sx, sy), Some(q.paso), sin_color, tipo, Some((a, b)));
            return Ok(());
        }
        let fuera = (self.e.clone(), self.sin_color, (self.ini, self.actual, self.origen, self.hay_punto));
        // El path puede hacer falta todavía, para trazarlo o recortar.
        let poli = (std::mem::take(&mut self.poli), self.con_poli);
        self.recortar(a, b, tipo == Tipo::RellenoPar);
        self.olvidar_path();
        let g = Grupo { aislado: true, eliminacion: false };
        let i = self.abrir_grupo();
        let dentro = self.e.recorte.clone();
        let celda = self.celda.take();
        self.sin_color = sin_color;
        for y in cy {
            for x in cx.clone() {
                let m = componer(&[1.0, 0.0, 0.0, 1.0, x as f64 * q.paso[0], y as f64 * q.paso[1]], m);
                self.e = Estado { recorte: dentro.clone(), ..e.clone() };
                self.olvidar_indices();
                let v = self.visible(&m, bb);
                if v[0] >= v[2] || v[1] >= v[3] {
                    continue;
                }
                self.recortar_a(&m, Some(bb));
                // Dos celdas que encajan cubren entre las dos todo el píxel de la frontera.
                let encajan = bb[2] - bb[0] <= q.paso[0] * 1.000001 && bb[3] - bb[1] <= q.paso[1] * 1.000001;
                if encajan && self.e.recorte.as_ref().is_some_and(|r| r.tiene_mascara()) {
                    self.e.mezcla = Modo::Suma;
                }
                let j = self.abrir_grupo();
                self.celda = if encajan { costuras::bordes(&m, bb) } else { None };
                self.ejecutar_forma(&q.forma, &m)?;
                self.celda = None;
                self.cerrar_grupo(j, g)?;
            }
        }
        self.celda = celda;
        self.cerrar_grupo(i, g)?;
        (self.e, self.sin_color, (self.ini, self.actual, self.origen, self.hay_punto)) = fuera;
        (self.poli, self.con_poli) = poli;
        self.olvidar_indices();
        Ok(())
    }
}

/// Qué copias de `b0..b1`, repetido cada `paso`, pisan `z0..z1`.
fn copias(z0: f64, z1: f64, b0: f64, b1: f64, paso: f64) -> Range<i64> {
    // Un roce por el redondeo no cuenta. Si la copia es enorme, lo que se mide es la zona.
    let nada = (1e-9 * paso).min(1e-6 * (z1 - z0));
    let a = ((z0 + nada - b1) / paso).floor() as i64 + 1;
    let b = ((z1 - nada - b0) / paso).ceil() as i64;
    a..b.max(a)
}

impl Forma {
    pub fn zona(&self, paso: Option<[f64; 2]>) -> [f64; 4] {
        let b = self.bbox.unwrap_or([0.0, 0.0, 1.0, 1.0]);
        paso.map_or(b, |p| [b[0], b[1], b[0] + p[0], b[1] + p[1]])
    }
}
