//! Intérprete de contenidos (ISO 32000-2, 7.8.2): convierte un trozo en una lista de dibujo en píxeles.
//!
//! Un contenido enorme se interpreta a trozos, desde varios hilos, antes de saber en qué estado empieza cada uno.
//! Se supone que es el último conocido y se apunta qué se ha usado de él (`Estado::her`, `Resultado::deps`). Al coser
//! se parchean los colores y los grosores; si falla algo que afecta a la geometría, el trozo se repite.
use crate::documento::{error, Documento, Error, Res};
use crate::fuente::Fuente;
use crate::objeto::{es_blanco, numero, Dic, Flujo, Obj};
use crate::recorte::Tapa;
use crate::pintura::{a_rgb, decode, Imagen, Muestras, Pintura};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

mod costuras;
mod enorme;
mod formas;
pub use formas::{invertir, Comun, Forma};
use formas::Patron;

/// Bytes legibles que tiene que haber detrás de un contenido; tienen que ser blancos.
pub const MARGEN: usize = 32;
/// Coordenada máxima, en píxeles. Lo que pasa de ahí se recorta, sin cambiar lo que se ve.
const LEJOS: f64 = 32768.0;
/// Guiones visibles de un path a partir de los cuales también se pinta un tono: solo con números disparatados.
const MAX_GUIONES: f64 = 1e6;
/// Un periodo de guiones más corto que esto, en píxeles, se pinta como un tono uniforme.
const PERIODO_MINIMO: f64 = 1.0 / 16.0;
/// Cuerpo, en píxeles, por debajo del cual las letras se pintan como cajas con la misma tinta.
const CUERPO_MINIMO: f64 = 1.0;
/// Marca de los espacios de color `Pattern`.
const PATRON: u8 = 128;

pub type Matriz = [f64; 6];
pub const IDENTIDAD: Matriz = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Primero `a` y después `b`.
#[inline(always)]
pub fn componer(a: &Matriz, b: &Matriz) -> Matriz {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}
#[inline(always)]
fn aplicar(m: &Matriz, x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// Qué partes del estado siguen siendo las supuestas al empezar el trozo.
mod her {
    pub const RELLENO: u8 = 1;
    pub const TRAZO: u8 = 2;
    pub const ANCHO: u8 = 4;
    pub const ESPACIO_R: u8 = 8;
    pub const ESPACIO_T: u8 = 16;
    pub const FUENTE: u8 = 32;
    pub const TEXTO: u8 = 64;
    pub const TODO: u8 = 127;
}

#[derive(Clone, Debug, PartialEq)]
struct Guion {
    tramos: Vec<f64>,
    fase: f64,
}

/// Recorte acumulado. `caja` (x0, y0, x1, y1) está en píxeles enteros; los bordes que no son rectos van en `forma`.
pub struct Recorte {
    pub caja: [i32; 4],
    pub forma: Option<Contorno>,
    pub padre: Option<Arc<Recorte>>,
    /// Cobertura dentro de la caja: ver `tapa`.
    pub mascara: OnceLock<Tapa>,
}
pub struct Contorno {
    pub pts: Vec<[f32; 2]>,
    pub subs: Vec<u32>,
    pub par: bool,
}
impl Recorte {
    pub fn tiene_mascara(&self) -> bool {
        self.forma.is_some() || self.padre.as_ref().is_some_and(|p| p.tiene_mascara())
    }
}

#[derive(Clone)]
pub struct Estado {
    ctm: Matriz,
    relleno: [f32; 3],
    trazo: [f32; 3],
    alfa_r: f32,
    alfa_t: f32,
    mezcla: Modo,
    mascara: Option<Arc<Mascara>>,
    /// Si no es un color uniforme.
    patron_r: Option<Arc<Patron>>,
    patron_t: Option<Arc<Patron>>,
    /// Componentes del espacio de color. Si es `Pattern`, `PATRON` más las del que lleva debajo.
    comp_r: u8,
    comp_t: u8,
    ancho: f64,
    tapa: u8,
    junta: u8,
    inglete: f64,
    guion: Option<Arc<Guion>>,
    fuente: Option<&'static Fuente>,
    cuerpo: f64,
    /// Tc, Tw, Tz, TL, Ts.
    texto: [f64; 5],
    modo: u8,
    recorte: Option<Arc<Recorte>>,
    /// Matrices del texto y de su línea. Con `recorta`, es lo único que `q` y `Q` no tocan.
    tm: Matriz,
    tlm: Matriz,
    /// Ha salido un `W` o un `W*` (cierto): el próximo path, además de pintarse, recorta.
    recorta: Option<bool>,
    her: u8,
}
impl Estado {
    pub fn inicial(ctm: Matriz) -> Estado {
        Estado {
            ctm,
            relleno: [0.0; 3],
            trazo: [0.0; 3],
            alfa_r: 1.0,
            alfa_t: 1.0,
            mezcla: Modo::Normal,
            mascara: None,
            patron_r: None,
            patron_t: None,
            comp_r: 1,
            comp_t: 1,
            ancho: 1.0,
            tapa: 0,
            junta: 0,
            inglete: 10.0,
            guion: None,
            fuente: None,
            cuerpo: 0.0,
            texto: [0.0, 0.0, 1.0, 0.0, 0.0],
            modo: 0,
            recorte: None,
            tm: IDENTIDAD,
            tlm: IDENTIDAD,
            recorta: None,
            her: 0,
        }
    }
    /// Sustituye lo que se suponía por lo que de verdad había.
    fn asentar(&mut self, real: &Estado) {
        let h = self.her;
        if h & her::RELLENO != 0 {
            self.relleno = real.relleno;
        }
        if h & her::TRAZO != 0 {
            self.trazo = real.trazo;
        }
        if h & her::ANCHO != 0 {
            self.ancho = real.ancho;
        }
        if h & her::ESPACIO_R != 0 {
            self.comp_r = real.comp_r;
        }
        if h & her::ESPACIO_T != 0 {
            self.comp_t = real.comp_t;
        }
        if h & her::FUENTE != 0 {
            (self.fuente, self.cuerpo) = (real.fuente, real.cuerpo);
        }
        if h & her::TEXTO != 0 {
            (self.tm, self.tlm) = (real.tm, real.tlm);
        }
        self.her = 0;
    }
    /// Si un trozo interpretado desde `self` vale también desde `real`, una vez asentado.
    fn vale(&self, real: &Estado, deps: u8) -> bool {
        let trazo = |e: &Estado| (e.alfa_r, e.alfa_t, e.tapa, e.junta, e.inglete, e.mezcla);
        let patron = |p: &Option<Arc<Patron>>| p.as_ref().map(Arc::as_ptr);
        let patrones = |e: &Estado| (patron(&e.patron_r), patron(&e.patron_t), e.mascara.as_ref().map(Arc::as_ptr));
        let fuente = |e: &Estado| (e.cuerpo, e.fuente.map(|f| f as *const Fuente));
        self.ctm == real.ctm
            && trazo(self) == trazo(real)
            && patrones(self) == patrones(real)
            && (self.modo, self.texto) == (real.modo, real.texto)
            && self.guion == real.guion
            && self.recorta == real.recorta
            && self.recorte.as_ref().map(Arc::as_ptr) == real.recorte.as_ref().map(Arc::as_ptr)
            && (deps & her::ESPACIO_R == 0 || self.comp_r == real.comp_r)
            && (deps & her::ESPACIO_T == 0 || self.comp_t == real.comp_t)
            && (deps & her::FUENTE == 0 || fuente(self) == fuente(real))
            && (deps & her::TEXTO == 0 || (self.tm, self.tlm) == (real.tm, real.tlm))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tipo {
    /// Con el número de vueltas distinto de cero, o par-impar.
    Relleno,
    RellenoPar,
    Trazo,
    /// `a..b` son cajas, no subtrazados.
    Cajas,
    /// Un grupo de transparencia: las piezas hasta `b`, que vienen justo detrás, se pintan aparte y se funden como un todo.
    Grupo,
    /// Un grupo que al final no hacía falta.
    Nada,
}

#[derive(Clone, Copy, Debug)]
pub struct Pieza {
    pub tipo: Tipo,
    her: u8,
    pub a: u32,
    pub b: u32,
    /// Sin premultiplicar.
    pub color: [f32; 4],
    pub estilo: u32,
    /// Índice en `Tramo::recortes` más uno.
    pub recorte: u32,
    /// Índice en `Tramo::pinturas` más uno. Cero si el color es uniforme.
    pub pintura: u32,
    /// Índice en `Tramo::efectos` más uno. Cero si se pone encima sin más.
    pub efecto: u32,
}

/// Modos de mezcla (ISO 32000-2, 11.3.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modo {
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    /// No es de la especificación: suma lo que cubre cada uno. Para trozos que encajan sin solaparse.
    Suma,
}
/// Cómo se funde una pieza con lo que hay debajo.
pub struct Efecto {
    pub modo: Modo,
    pub mascara: Option<Arc<Mascara>>,
}
/// Máscara suave.
pub struct Mascara {
    pub tramo: Tramo,
    /// Cuenta la luminosidad, no la opacidad.
    pub luminosidad: bool,
    /// Luminosidad de lo que el grupo no tapa.
    pub fondo: f32,
    /// Función de transferencia, en puntos repartidos de 0 a 1.
    pub traslado: Option<Vec<f32>>,
}

#[derive(Clone, Copy, Debug)]
pub struct Estilo {
    /// Parte lineal de la matriz: la pluma es un círculo en el espacio del usuario.
    pub l: [f64; 4],
    pub ancho: f64,
    pub tapa: u8,
    pub junta: u8,
    pub inglete: f64,
    /// Fracción pintada, si los guiones no se distinguen. Entonces `a..b` son los segmentos, en `Tramo::segmentos`.
    pub tono: f32,
    pub a: u32,
    pub b: u32,
    her: bool,
}
impl Estilo {
    /// Cuánto se puede separar la tinta de la línea, por exceso y con el pico de las esquinas.
    pub fn alcance(&self) -> f64 {
        let pico = if self.junta == 0 { self.inglete.max(1.5) } else { 1.5 };
        (0.5 * self.ancho * self.l.iter().map(|v| v * v).sum::<f64>().sqrt()).max(0.5) * pico + 1.0
    }
}

/// Una caja con la opacidad media de lo que hay dentro.
#[derive(Clone, Copy, Debug)]
pub struct Caja {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub cob: f32,
}

pub const CERRADO: u32 = 1 << 31;

/// Lista de dibujo.
#[derive(Default)]
pub struct Tramo {
    pub pts: Vec<[f32; 2]>,
    /// Dónde empieza cada subtrazado en `pts`, con el bit `CERRADO`.
    pub subs: Vec<u32>,
    pub cajas: Vec<Caja>,
    /// Con toda su precisión: un error en la posición de dos franjas contiguas se ve.
    pub segmentos: Vec<[[f64; 2]; 2]>,
    pub piezas: Vec<Pieza>,
    pub estilos: Vec<Estilo>,
    pub recortes: Vec<Arc<Recorte>>,
    pub pinturas: Vec<Arc<Pintura>>,
    pub efectos: Vec<Efecto>,
}
impl Tramo {
    /// Todas las pinturas, también las de las máscaras.
    pub fn todas<'a>(&'a self, sal: &mut Vec<&'a Pintura>) {
        sal.extend(self.pinturas.iter().map(|p| &**p));
        self.efectos.iter().filter_map(|e| e.mascara.as_ref()).for_each(|m| m.tramo.todas(sal));
    }
    /// Si algo se mezcla con lo que tiene debajo, y por tanto no se puede pintar aparte.
    pub fn mezcla(&self) -> bool {
        self.efectos.iter().any(|e| e.modo != Modo::Normal)
    }
    /// Suelta la memoria que le sobra.
    pub fn ajustar(&mut self) {
        self.pts.shrink_to_fit();
        self.subs.shrink_to_fit();
        self.cajas.shrink_to_fit();
        self.piezas.shrink_to_fit();
    }
    /// Lo deja como nuevo, pero con su memoria.
    pub fn vaciar(&mut self) {
        self.pts.clear();
        self.subs.clear();
        self.cajas.clear();
        self.segmentos.clear();
        self.piezas.clear();
        self.estilos.clear();
        self.recortes.clear();
        self.pinturas.clear();
        self.efectos.clear();
    }
}
/// Puntos del subtrazado `i` y si está cerrado.
#[inline(always)]
pub fn sub<'a>(pts: &'a [[f32; 2]], subs: &[u32], i: u32) -> (&'a [[f32; 2]], bool) {
    let a = subs[i as usize];
    let b = subs.get(i as usize + 1).map_or(pts.len(), |b| (b & !CERRADO) as usize);
    (&pts[(a & !CERRADO) as usize..b], a & CERRADO != 0)
}

/// El primer path que acaba en un trozo: puede ser la continuación de uno que ya venía.
#[derive(Clone)]
pub struct Primero {
    pub subs: Range<u32>,
    pub piezas: Range<usize>,
    /// No se puede pintar por partes: recorta, lleva guiones, o rellena y traza a la vez.
    pub indivisible: bool,
}

/// Lo que sale de interpretar un trozo.
pub struct Resultado {
    pub tramo: Tramo,
    /// Bytes consumidos, hasta el final del último operador completo.
    pub hasta: usize,
    pub fin: Estado,
    /// Estados guardados con `q` y sin recuperar.
    pub pila: Vec<Estado>,
    pub primero: Option<Primero>,
    /// Primer subtrazado del path que queda abierto.
    pub abierto: u32,
    /// Lo que este trozo añade al path abierto, como en `Previo`.
    pub poli: Vec<(bool, f64, f64)>,
    /// Ha continuado un subtrazado que no empieza aquí.
    pub quiere_previo: bool,
    deps: u8,
    asumido: Option<Box<Estado>>,
    /// Piezas que hay que parchear.
    parches: Vec<u32>,
}
impl Resultado {
    /// Comprueba lo supuesto contra el estado real. Si no vale devuelve falso y hay que repetir el trozo.
    pub fn asentar(&mut self, real: &Estado) -> bool {
        let Some(a) = self.asumido.take() else { return true };
        if !a.vale(real, self.deps) {
            return false;
        }
        for &i in &self.parches {
            let p = &mut self.tramo.piezas[i as usize];
            p.color[..3].copy_from_slice(if p.her & her::RELLENO != 0 { &real.relleno } else { &real.trazo });
        }
        for e in self.tramo.estilos.iter_mut().filter(|e| e.her) {
            e.ancho = real.ancho;
        }
        self.fin.asentar(real);
        for e in &mut self.pila {
            e.asentar(real);
        }
        true
    }
}

/// Principio de un path que viene de trozos anteriores.
#[derive(Default)]
pub struct Previo {
    pub pts: Vec<[f32; 2]>,
    pub subs: Vec<u32>,
    /// Con toda su precisión, si hay guiones: (empieza subtrazado, x, y).
    pub poli: Vec<(bool, f64, f64)>,
}

/// Lo que no cambia mientras se interpreta una página.
pub struct Contexto<'a> {
    pub doc: &'a Documento,
    pub recursos: Obj,
    /// Tamaño del lienzo en píxeles.
    pub w: usize,
    pub h: usize,
    /// Matriz con la que empieza el contenido.
    pub base: Matriz,
    pub comun: Arc<Comun>,
}
impl<'a> Contexto<'a> {
    pub fn nuevo(doc: &'a Documento, recursos: Obj, w: usize, h: usize) -> Self {
        Contexto { doc, recursos, w, h, base: IDENTIDAD, comun: Arc::default() }
    }
    /// Otro lienzo de la misma página.
    pub fn de(&self, w: usize, h: usize) -> Contexto<'a> {
        Contexto { doc: self.doc, recursos: Obj::Nulo, w, h, base: IDENTIDAD, comun: self.comun.clone() }
    }
}

// --------------------------------------------------------------------------------------------- léxico

const BLANCO: u8 = 0;
const LETRA: u8 = 1;
const NUMERO: u8 = 2;
const DELIM: u8 = 3;
static CLASE: [u8; 256] = {
    let mut t = [LETRA; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = match i as u8 {
            0 | 9 | 10 | 12 | 13 | 32 => BLANCO,
            b'0'..=b'9' | b'+' | b'-' | b'.' => NUMERO,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%' => DELIM,
            _ => LETRA,
        };
        i += 1;
    }
    t
};

/// Valor y cantidad de las cifras con las que empiezan los 8 bytes de `v`.
#[inline(always)]
fn cifras(v: u64) -> (u64, u32) {
    let x = v ^ 0x3030_3030_3030_3030;
    // Bit alto de cada byte que no es una cifra. El acarreo solo estropea los que van detrás.
    let no = (x.wrapping_add(0x7676_7676_7676_7676) | x) & 0x8080_8080_8080_8080;
    let n = no.trailing_zeros() / 8;
    if n == 0 {
        return (0, 0);
    }
    let y = x << (64 - 8 * n);
    let y = (y & 0x0F0F_0F0F_0F0F_0F0F).wrapping_mul(2561) >> 8;
    let y = (y & 0x00FF_00FF_00FF_00FF).wrapping_mul(6_553_601) >> 16;
    (((y & 0x0000_FFFF_0000_FFFF).wrapping_mul(42_949_672_960_001)) >> 32, n)
}
const P10: [f64; 9] = [1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8];
const E10: [u64; 9] = [1, 10, 100, 1000, 10_000, 100_000, 1_000_000, 10_000_000, 100_000_000];

#[inline(always)]
fn ocho(b: &[u8], p: usize) -> u64 {
    debug_assert!(p + 8 <= b.len());
    // Solo se llama a menos de 20 bytes del principio de un elemento, y detrás del último hay MARGEN.
    u64::from_le(unsafe { (b.as_ptr().add(p) as *const u64).read_unaligned() })
}
#[inline(always)]
fn clase(b: &[u8], p: usize) -> u8 {
    debug_assert!(p < b.len());
    // Igual que `ocho`: nunca se mira más allá del margen.
    CLASE[unsafe { *b.get_unchecked(p) } as usize]
}

/// El número que empieza en `p` y dónde acaba. Detrás tiene que haber `MARGEN` bytes.
#[inline(always)]
fn leer_numero(b: &[u8], p: usize) -> (f64, usize) {
    let c = b[p];
    let signo = (c == b'-' || c == b'+') as usize;
    let (mut m, n1) = cifras(ocho(b, p + signo));
    let (mut q, mut n2) = (p + signo + n1 as usize, 0);
    if n1 < 8 {
        if b[q] == b'.' {
            let (f, n) = cifras(ocho(b, q + 1));
            (m, n2) = (m * E10[n as usize] + f, n);
            q += 1 + n as usize;
        }
        if n1 + n2 > 0 && n2 < 8 && matches!(clase(b, q), BLANCO | DELIM) {
            let v = m as f64 / P10[n2 as usize];
            return (if c == b'-' { -v } else { v }, q);
        }
    }
    leer_numero_raro(b, p)
}
/// Los números que vienen seguidos desde `p`, para `f`, y dónde se sigue.
#[inline(always)]
fn numeros(b: &[u8], mut p: usize, n: usize, mut f: impl FnMut(f64)) -> usize {
    // Casi siempre van separados por un blanco. Dónde acaba cada uno se adivina aparte, sin esperar a sus cifras: así
    // el siguiente se puede ir leyendo a la vez.
    while p < n && clase(b, p) == NUMERO {
        let fin = bajos(ocho(b, p)) as u128 | (bajos(ocho(b, p + 8)) as u128) << 64;
        let e = p + (fin.trailing_zeros() / 8) as usize;
        let (v, q) = leer_numero(b, p);
        f(v);
        // Si acaba donde se adivinó, acaba en un blanco: no es una cifra ni una letra y está por debajo de 0x21.
        p = if q == e && fin != 0 { e + 1 } else { tras_numero(b, q) };
    }
    p
}
/// Bit alto de los bytes de `v` que valen como mucho 0x20. Detrás del primero puede marcar alguno más.
#[inline(always)]
fn bajos(v: u64) -> u64 {
    v.wrapping_sub(0x2121_2121_2121_2121) & !v & 0x8080_8080_8080_8080
}
/// Por dónde se sigue tras un número que acaba en `q`, si no acababa donde se había adivinado.
#[cold]
#[inline(never)]
fn tras_numero(b: &[u8], q: usize) -> usize {
    q + (clase(b, q) == BLANCO) as usize
}
/// Muchas cifras, o algo que no es un número: entonces vale cero, como en otros lectores.
#[cold]
fn leer_numero_raro(b: &[u8], p: usize) -> (f64, usize) {
    let mut q = p;
    while q < b.len() && matches!(CLASE[b[q] as usize], NUMERO | LETRA) {
        q += 1;
    }
    (numero(&b[p..q]).and_then(|o| o.num()).unwrap_or(0.0), q)
}

const fn op(s: &str) -> u32 {
    let b = s.as_bytes();
    let (mut k, mut i) = (0, 0);
    while i < b.len() {
        k |= (b[i] as u32) << (8 * i);
        i += 1;
    }
    k
}

/// El primer sitio desde el que se puede interpretar sin saber lo anterior: donde acaba un path, un texto o un `Q`, o
/// donde empieza un subtrazado. Es una conjetura: al coser se comprueba que no caía, por ejemplo, en una cadena.
pub fn punto_seguro(b: &[u8], n: usize) -> Option<usize> {
    assert!(b.len() >= n + MARGEN);
    let mut p = 0;
    while p < n && !es_blanco(b[p]) {
        p += 1;
    }
    let (mut nums, mut k) = ([0usize; 4], 0);
    while p < n {
        match CLASE[b[p] as usize] {
            BLANCO => p += 1,
            NUMERO => {
                nums[k % 4] = p;
                k += 1;
                p = leer_numero(b, p).1;
            }
            DELIM => {
                k = 0;
                p += 1;
                while b[p - 1] == b'/' && p < n && matches!(CLASE[b[p] as usize], LETRA | NUMERO) {
                    p += 1;
                }
            }
            _ => {
                let ini = p;
                while p < n && CLASE[b[p] as usize] == LETRA {
                    p += 1;
                }
                if p >= n {
                    return None;
                }
                match &b[ini..p] {
                    b"m" if k >= 2 => return Some(nums[(k - 2) % 4]),
                    b"re" if k >= 4 => return Some(nums[k % 4]),
                    b"h" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" | b"Q" | b"ET" => return Some(p),
                    _ => k = 0,
                }
            }
        }
    }
    None
}

/// Si en `b` solo quedan blancos: una conjetura de `punto_seguro` buena no deja nada a medias.
pub fn es_vacio(b: &[u8]) -> bool {
    b.iter().all(|&c| es_blanco(c))
}

// ---------------------------------------------------------------------------------------- intérprete

#[derive(Clone, Copy)]
enum Elem {
    Num(f64),
    /// Dentro de `Interprete::letras`.
    Cad(u32, u32),
}

pub struct Interprete<'a> {
    cx: &'a Contexto<'a>,
    recursos: Obj,
    /// Matriz con la que empieza el contenido en curso: de ella parten las de los patrones.
    base: Matriz,
    /// Se pinta con el color de fuera, y los operadores de color no cuentan.
    sin_color: bool,
    e: Estado,
    pila: Vec<Estado>,
    t: Tramo,
    /// Primer subtrazado del path en curso.
    ini: u32,
    /// Punto actual y principio del subtrazado, en píxeles.
    actual: (f64, f64),
    origen: (f64, f64),
    hay_punto: bool,
    /// El subtrazado en curso se ha salido de LEJOS.
    fuera: bool,
    /// El path en curso con toda su precisión, si hay guiones o un punto muy lejano: (empieza subtrazado, x, y).
    poli: Vec<(bool, f64, f64)>,
    con_poli: bool,
    /// Bordes de la celda de patrón que se está dibujando, si encaja con sus vecinas.
    celda: Option<costuras::Celda>,
    nums: [f64; 32],
    nn: usize,
    nombre: (usize, usize),
    arreglo: Vec<Elem>,
    letras: Vec<u8>,
    /// Profundidad de formularios.
    nivel: u32,
    estilo: Option<u32>,
    idx_recorte: Option<u32>,
    idx_efecto: Option<u32>,
    fuente_vista: (Vec<u8>, Option<&'static Fuente>),
    deps: u8,
    parches: Vec<u32>,
    primero: Option<Primero>,
    quiere_previo: bool,
    /// Ha hecho falta algo del estado real que no se puede parchear, o hay un fallo.
    perdido: bool,
    fallo: Option<Error>,
}

impl<'a> Interprete<'a> {
    fn nuevo(cx: &'a Contexto<'a>, e: Estado, pila: Vec<Estado>, previo: Previo) -> Self {
        let pt = |p: &[f32; 2]| (p[0] as f64, p[1] as f64);
        let ultimo = previo.subs.last().copied();
        let origen = ultimo.map_or((0.0, 0.0), |s| pt(&previo.pts[(s & !CERRADO) as usize]));
        let cerrado = ultimo.is_some_and(|s| s & CERRADO != 0);
        Interprete {
            cx,
            recursos: cx.recursos.clone(),
            base: cx.base,
            sin_color: false,
            e,
            pila,
            ini: 0,
            actual: if cerrado { origen } else { previo.pts.last().map_or((0.0, 0.0), pt) },
            origen,
            hay_punto: ultimo.is_some(),
            fuera: false,
            t: Tramo { pts: previo.pts, subs: previo.subs, ..Tramo::default() },
            poli: previo.poli,
            con_poli: false,
            celda: None,
            nums: [0.0; 32],
            nn: 0,
            nombre: (0, 0),
            arreglo: Vec::new(),
            letras: Vec::new(),
            nivel: 0,
            estilo: None,
            idx_recorte: None,
            idx_efecto: None,
            fuente_vista: (Vec::new(), None),
            deps: 0,
            parches: Vec::new(),
            primero: None,
            quiere_previo: false,
            perdido: false,
            fallo: None,
        }
    }

    /// Interpreta `b[..n]`, que tiene que ir seguido de `MARGEN` blancos, desde un estado conocido.
    pub fn exacto(cx: &'a Contexto<'a>, e: Estado, pila: Vec<Estado>, previo: Previo, b: &[u8], n: usize) -> Res<Resultado> {
        let mut i = Self::nuevo(cx, e, pila, previo);
        let hasta = i.ejecutar(b, n, true)?;
        Ok(i.resultado(hasta, None))
    }
    /// Lo mismo suponiendo que empieza en `e`. `None` si no se puede sin saber más.
    /// `t` es un tramo vacío del que se aprovecha la memoria.
    pub fn especular(cx: &'a Contexto<'a>, mut e: Estado, t: Tramo, b: &[u8], n: usize) -> Option<Resultado> {
        e.her = her::TODO;
        let mut i = Self::nuevo(cx, e.clone(), Vec::new(), Previo::default());
        i.t = t;
        // Un error también puede venir de haber empezado mal: ya saldrá otra vez si es de verdad.
        let hasta = i.ejecutar(b, n, false).ok()?;
        (!i.perdido).then(|| i.resultado(hasta, Some(Box::new(e))))
    }
    fn resultado(self, hasta: usize, asumido: Option<Box<Estado>>) -> Resultado {
        Resultado {
            tramo: self.t,
            hasta,
            fin: self.e,
            pila: self.pila,
            primero: self.primero,
            abierto: self.ini,
            poli: self.poli,
            quiere_previo: self.quiere_previo,
            deps: self.deps,
            asumido,
            parches: self.parches,
        }
    }

    fn ejecutar(&mut self, b: &[u8], n: usize, exacto: bool) -> Res<usize> {
        assert!(b.len() >= n + MARGEN);
        let (mut p, mut hasta) = (0, 0);
        // Un formulario no puede recuperar estados de fuera.
        let base = if self.nivel == 0 { 0 } else { self.pila.len() };
        while p < n {
            match clase(b, p) {
                BLANCO => p += 1,
                NUMERO => {
                    p = numeros(b, p, n, |v| {
                        self.nums[self.nn & 31] = v;
                        self.nn += 1;
                    })
                }
                LETRA => {
                    let ini = p;
                    let mut k;
                    if clase(b, p + 1) != LETRA {
                        k = b[p] as u32;
                        p += 1;
                        if k == op("d") && matches!(b[p], b'0' | b'1') {
                            (p, k) = (p + 1, 0); // d0 y d1
                        }
                    } else if clase(b, p + 2) != LETRA {
                        k = b[p] as u32 | (b[p + 1] as u32) << 8;
                        p += 2;
                    } else {
                        while p < n && clase(b, p) == LETRA {
                            p += 1;
                        }
                        k = if p - ini == 3 { b[ini] as u32 | (b[ini + 1] as u32) << 8 | (b[ini + 2] as u32) << 16 } else { 0 };
                    }
                    if p >= n {
                        break;
                    }
                    self.operador(k, b, base, exacto)?;
                    if self.perdido {
                        if let Some(e) = self.fallo.take() {
                            return Err(e);
                        }
                        break;
                    }
                    self.nn = 0;
                    if !self.arreglo.is_empty() {
                        self.arreglo.clear();
                        self.letras.clear();
                    }
                    hasta = p;
                }
                _ => match self.delimitado(b, p, n) {
                    Some(q) => p = q,
                    None => break,
                },
            }
        }
        Ok(hasta)
    }

    /// Nombres, cadenas, listas, diccionarios y comentarios. `None` si no acaban en este trozo.
    fn delimitado(&mut self, b: &[u8], mut p: usize, n: usize) -> Option<usize> {
        match b[p] {
            b'/' => {
                let ini = p + 1;
                p = ini;
                while p < n && matches!(CLASE[b[p] as usize], LETRA | NUMERO) {
                    p += 1;
                }
                self.nombre = (ini, p);
                (p < n).then_some(p)
            }
            b'(' => {
                let ini = self.letras.len() as u32;
                let q = self.cadena(b, p, n)?;
                self.arreglo.push(Elem::Cad(ini, self.letras.len() as u32));
                Some(q)
            }
            b'<' if b[p + 1] != b'<' => {
                let ini = self.letras.len() as u32;
                let mut alta = None;
                loop {
                    p += 1;
                    if p >= n {
                        return None;
                    }
                    let v = match b[p] {
                        c @ b'0'..=b'9' => c - b'0',
                        c @ b'a'..=b'f' => c - b'a' + 10,
                        c @ b'A'..=b'F' => c - b'A' + 10,
                        b'>' => break,
                        _ => continue,
                    };
                    match alta.take() {
                        None => alta = Some(v),
                        Some(a) => self.letras.push(a << 4 | v),
                    }
                }
                if let Some(a) = alta {
                    self.letras.push(a << 4);
                }
                self.arreglo.push(Elem::Cad(ini, self.letras.len() as u32));
                Some(p + 1)
            }
            b'[' => {
                p += 1;
                while p < n {
                    match (CLASE[b[p] as usize], b[p]) {
                        (_, b']') => return Some(p + 1),
                        (NUMERO, _) => {
                            let (v, q) = leer_numero(b, p);
                            self.arreglo.push(Elem::Num(v));
                            p = q;
                        }
                        (DELIM, b'(' | b'<' | b'/' | b'%') => p = self.delimitado(b, p, n)?,
                        _ => p += 1,
                    }
                }
                None
            }
            b'%' => {
                while p < n && b[p] != b'\n' && b[p] != b'\r' {
                    p += 1;
                }
                (p < n).then_some(p)
            }
            b'<' => {
                // Un diccionario solo aparece en marcas (BDC, DP): se salta.
                let mut nivel = 0;
                while p + 1 < n {
                    match (b[p], b[p + 1]) {
                        (b'<', b'<') => {
                            nivel += 1;
                            p += 2;
                        }
                        (b'>', b'>') => {
                            nivel -= 1;
                            p += 2;
                            if nivel == 0 {
                                return Some(p);
                            }
                        }
                        (b'(', _) => {
                            let k = self.letras.len();
                            p = self.cadena(b, p, n)?;
                            self.letras.truncate(k);
                        }
                        _ => p += 1,
                    }
                }
                None
            }
            _ => Some(p + 1), // un cierre suelto
        }
    }

    fn cadena(&mut self, b: &[u8], mut p: usize, n: usize) -> Option<usize> {
        let mut nivel = 0;
        while p < n {
            let c = b[p];
            p += 1;
            match c {
                b'(' => {
                    nivel += 1;
                    if nivel == 1 {
                        continue;
                    }
                }
                b')' => {
                    nivel -= 1;
                    if nivel == 0 {
                        return Some(p);
                    }
                }
                b'\\' => {
                    if p + 3 >= n {
                        return None;
                    }
                    let e = b[p];
                    p += 1;
                    let v = match e {
                        b'n' => b'\n',
                        b'r' => b'\r',
                        b't' => b'\t',
                        b'b' => 8,
                        b'f' => 12,
                        b'\r' => {
                            p += usize::from(b[p] == b'\n');
                            continue;
                        }
                        b'\n' => continue,
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                if matches!(b[p], b'0'..=b'7') {
                                    v = v * 8 + (b[p] - b'0') as u32;
                                    p += 1;
                                }
                            }
                            v as u8
                        }
                        e => e,
                    };
                    self.letras.push(v);
                    continue;
                }
                b'\r' => {
                    p += usize::from(b[p] == b'\n');
                    self.letras.push(b'\n');
                    continue;
                }
                _ => {}
            }
            self.letras.push(c);
        }
        None
    }

    #[inline(always)]
    fn operador(&mut self, k: u32, b: &[u8], base: usize, exacto: bool) -> Res<()> {
        const M: u32 = op("m");
        const L: u32 = op("l");
        const RE: u32 = op("re");
        const H: u32 = op("h");
        let (x, y) = (self.nums[0], self.nums[1]);
        match k {
            M if self.nn >= 2 => self.mover(x, y),
            L if self.nn >= 2 => self.linea(x, y),
            RE if self.nn >= 4 => self.rectangulo(x, y, self.nums[2], self.nums[3]),
            H => self.cerrar(),
            _ => return self.operador_resto(k, b, base, exacto),
        }
        Ok(())
    }

    fn operador_resto(&mut self, k: u32, b: &[u8], base: usize, exacto: bool) -> Res<()> {
        macro_rules! ops {
            ($($n:ident = $s:literal),* $(,)?) => { $(const $n: u32 = op($s);)* };
        }
        ops! {
            C = "c", V = "v", Y = "y", FF = "f", FM = "F", FP = "f*", S = "S", SS = "s", B = "B", BP = "B*", BB = "b", BBP = "b*", N = "n",
            W = "W", WP = "W*", Q = "q", QQ = "Q", CM = "cm", LW = "w", J = "J", JJ = "j", MM = "M", D = "d", GS = "gs",
            RG = "RG", RGG = "rg", G = "G", GG = "g", K = "K", KK = "k", CS = "CS", CSS = "cs", SC = "SC", SCC = "sc", SCN = "SCN", SCNN = "scn",
            BT = "BT", TF = "Tf", TD = "Td", TDD = "TD", TM = "Tm", TA = "T*", TJ = "Tj", TJJ = "TJ", COM = "'", COM2 = "\"",
            TC = "Tc", TW = "Tw", TZ = "Tz", TL = "TL", TS = "Ts", TR = "Tr", DO = "Do", SH = "sh", BI = "BI",
        }
        let v: [f64; 6] = self.nums[..6].try_into().unwrap();
        let nn = self.nn;
        match k {
            C if nn >= 6 => self.curva(v),
            V if nn >= 4 => {
                let (m, a) = (self.e.ctm, self.actual);
                self.curva_px(a, aplicar(&m, v[0], v[1]), aplicar(&m, v[2], v[3]));
            }
            Y if nn >= 4 => self.curva([v[0], v[1], v[2], v[3], v[2], v[3]]),
            FF | FM => self.pintar(Some(false), false),
            FP => self.pintar(Some(true), false),
            S => self.pintar(None, true),
            SS => {
                self.cerrar();
                self.pintar(None, true);
            }
            B => self.pintar(Some(false), true),
            BP => self.pintar(Some(true), true),
            BB | BBP => {
                self.cerrar();
                self.pintar(Some(k == BBP), true);
            }
            N => self.pintar(None, false),
            W => self.e.recorta = Some(false),
            WP => self.e.recorta = Some(true),
            Q => {
                if self.pila.len() > 1 << 16 {
                    return error("demasiados q anidados");
                }
                self.pila.push(self.e.clone());
            }
            QQ => {
                if self.pila.len() > base {
                    let e = std::mem::replace(&mut self.e, self.pila.pop().unwrap());
                    (self.e.tm, self.e.tlm, self.e.recorta) = (e.tm, e.tlm, e.recorta);
                    self.e.her = self.e.her & !her::TEXTO | e.her & her::TEXTO;
                    self.olvidar_indices();
                } else if !exacto {
                    self.perdido = true;
                }
            }
            CM if nn >= 6 => {
                self.e.ctm = componer(&v, &self.e.ctm);
                self.estilo = None;
            }
            LW if nn >= 1 => {
                self.e.ancho = v[0].abs();
                self.e.her &= !her::ANCHO;
                self.estilo = None;
            }
            J | JJ | MM if nn >= 1 => {
                match k {
                    J => self.e.tapa = v[0] as u8,
                    JJ => self.e.junta = v[0] as u8,
                    _ => self.e.inglete = v[0],
                }
                self.estilo = None;
            }
            D => {
                let tramos = self.arreglo.iter().filter_map(|e| if let Elem::Num(v) = e { Some(v.max(0.0)) } else { None }).collect();
                self.guiones(tramos, if nn > 0 { v[0] } else { 0.0 });
            }
            GS => self.estado_grafico(b)?,
            RGG if nn >= 3 => self.color_de(false, &v[..3]),
            RG if nn >= 3 => self.color_de(true, &v[..3]),
            GG if nn >= 1 => self.color_de(false, &v[..1]),
            G if nn >= 1 => self.color_de(true, &v[..1]),
            KK if nn >= 4 => self.color_de(false, &v[..4]),
            K if nn >= 4 => self.color_de(true, &v[..4]),
            CS | CSS => {
                let n = self.espacio(&b[self.nombre.0..self.nombre.1])?;
                if n >= PATRON as usize {
                    self.espacio_de_patrones(k == CS, n as u8);
                    return Ok(());
                }
                self.color_de(k == CS, if n == 4 { &[0.0, 0.0, 0.0, 1.0] } else { &[0.0; 3][..n] });
            }
            SC | SCN | SCC | SCNN => {
                let trazo = k == SC || k == SCN;
                let (n, bit) = if trazo { (self.e.comp_t, her::ESPACIO_T) } else { (self.e.comp_r, her::ESPACIO_R) };
                self.deps |= self.e.her & bit;
                if n >= PATRON {
                    self.patron(trazo, b, &v[..(n - PATRON) as usize])?;
                } else if nn >= n as usize {
                    self.color(trazo, &v[..n as usize]);
                } else if exacto {
                    return error("número de componentes de color inválido");
                } else {
                    self.perdido = true;
                }
            }
            BT => self.colocar_texto(IDENTIDAD),
            TF => {
                let n = &b[self.nombre.0..self.nombre.1];
                if self.fuente_vista.1.is_none() || self.fuente_vista.0 != n {
                    self.fuente_vista = (n.to_vec(), Some(self.buscar_fuente(n)?));
                }
                (self.e.fuente, self.e.cuerpo) = (self.fuente_vista.1, v[0]);
                self.e.her &= !her::FUENTE;
            }
            TD if nn >= 2 => self.linea_de_texto(v[0], v[1]),
            TDD if nn >= 2 => {
                self.e.texto[3] = -v[1];
                self.linea_de_texto(v[0], v[1]);
            }
            TM if nn >= 6 => self.colocar_texto(v),
            TA => self.linea_de_texto(0.0, -self.e.texto[3]),
            TJ | TJJ => self.mostrar()?,
            COM | COM2 => {
                if k == COM2 && nn >= 2 {
                    (self.e.texto[1], self.e.texto[0]) = (v[0], v[1]);
                }
                self.linea_de_texto(0.0, -self.e.texto[3]);
                self.mostrar()?;
            }
            TC if nn >= 1 => self.e.texto[0] = v[0],
            TW if nn >= 1 => self.e.texto[1] = v[0],
            TZ if nn >= 1 => self.e.texto[2] = v[0] / 100.0,
            TL if nn >= 1 => self.e.texto[3] = v[0],
            TS if nn >= 1 => self.e.texto[4] = v[0],
            TR if nn >= 1 => self.e.modo = v[0] as u8,
            DO => self.formulario(b)?,
            SH => self.sombreado(b)?,
            BI => return error("Galgo todavía no dibuja imágenes en línea"),
            _ => {} // marcas, BX/EX y operadores desconocidos o con operandos de menos
        }
        Ok(())
    }

    // ---------------------------------------------------------------------------------------- paths

    /// Añade un punto al subtrazado en curso.
    #[inline(always)]
    fn poner(&mut self, x: f64, y: f64) {
        if x.abs().max(y.abs()) >= LEJOS {
            self.guardar_poli();
        }
        self.poner_suelto(x, y);
        if self.con_poli || self.e.guion.is_some() {
            self.poli.push((false, x, y));
        }
    }
    #[inline(always)]
    fn poner_suelto(&mut self, x: f64, y: f64) {
        if x.abs() < LEJOS && y.abs() < LEJOS && !self.fuera {
            self.t.pts.push([x as f32, y as f32]);
        } else {
            self.poner_lejos(x, y);
        }
        self.actual = (x, y);
    }
    /// Con un extremo muy lejos, el segmento se parte donde cruza el borde de la zona útil y lo de fuera se aplasta
    /// contra él: dentro no cambia ni el dibujo ni el número de vueltas.
    #[cold]
    fn poner_lejos(&mut self, x: f64, y: f64) {
        let a = self.actual;
        let mut cortes = vec![];
        for (eje, p, q) in [(0, a.0, x), (1, a.1, y)] {
            for b in [-LEJOS, LEJOS] {
                let t = (b - p) / (q - p);
                if t > 0.0 && t < 1.0 {
                    cortes.push((t, eje, b));
                }
            }
        }
        cortes.sort_by(|a, b| a.0.total_cmp(&b.0));
        let apretar = |v: f64| if v > -LEJOS { v.min(LEJOS) as f32 } else { -LEJOS as f32 };
        for (t, eje, b) in cortes {
            let mut p = [a.0 + (x - a.0) * t, a.1 + (y - a.1) * t];
            p[eje] = b; // que el redondeo no la meta dentro
            self.t.pts.push(p.map(apretar));
        }
        self.t.pts.push([apretar(x), apretar(y)]);
        self.fuera = true;
    }
    #[inline(always)]
    fn empezar_suelto(&mut self, x: f64, y: f64) {
        self.t.subs.push(self.t.pts.len() as u32);
        (self.actual, self.fuera) = ((x, y), false);
        self.poner_suelto(x, y);
    }
    #[inline(always)]
    fn empezar(&mut self, x: f64, y: f64) {
        if x.abs().max(y.abs()) >= LEJOS {
            self.guardar_poli();
        }
        self.empezar_suelto(x, y);
        (self.origen, self.hay_punto) = ((x, y), true);
        if self.con_poli || self.e.guion.is_some() {
            self.poli.push((true, x, y));
        }
    }
    #[inline(always)]
    fn mover(&mut self, x: f64, y: f64) {
        let (x, y) = aplicar(&self.e.ctm, x, y);
        self.empezar(x, y);
    }
    /// Si hay un punto desde el que seguir. Tras un `h` empieza otro subtrazado en el mismo origen.
    #[inline(always)]
    fn asegurar(&mut self) -> bool {
        if !self.hay_punto {
            self.quiere_previo |= self.primero.is_none();
            return false;
        }
        if self.t.subs.last().is_some_and(|s| s & CERRADO != 0) {
            self.empezar(self.origen.0, self.origen.1);
        }
        true
    }
    #[inline(always)]
    fn linea(&mut self, x: f64, y: f64) {
        if self.asegurar() {
            let (x, y) = aplicar(&self.e.ctm, x, y);
            self.poner(x, y);
        }
    }
    #[inline(always)]
    fn rectangulo(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let m = self.e.ctm;
        let a = aplicar(&m, x, y);
        self.empezar(a.0, a.1);
        for (x, y) in [(x + w, y), (x + w, y + h), (x, y + h)] {
            let (x, y) = aplicar(&m, x, y);
            self.poner(x, y);
        }
        self.cerrar();
    }
    #[inline(always)]
    fn cerrar(&mut self) {
        if !self.hay_punto {
            self.quiere_previo |= self.primero.is_none();
            return;
        }
        let Some(s) = self.t.subs.last_mut() else { return };
        if *s & CERRADO != 0 {
            return;
        }
        *s |= CERRADO;
        if self.fuera {
            self.poner_lejos(self.origen.0, self.origen.1);
        }
        if self.con_poli || self.e.guion.is_some() {
            self.poli.push((false, self.origen.0, self.origen.1));
        }
        self.actual = self.origen;
    }
    fn curva(&mut self, v: [f64; 6]) {
        let m = self.e.ctm;
        self.curva_px(aplicar(&m, v[0], v[1]), aplicar(&m, v[2], v[3]), aplicar(&m, v[4], v[5]));
    }
    /// Aplana la cúbica con un error de hasta 1/20 de píxel.
    fn curva_px(&mut self, b: (f64, f64), c: (f64, f64), d: (f64, f64)) {
        if !self.asegurar() {
            return;
        }
        let a = self.actual;
        let curvatura = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| (p.0 - 2.0 * q.0 + r.0).hypot(p.1 - 2.0 * q.1 + r.1);
        let err = curvatura(a, b, c).max(curvatura(b, c, d));
        let n = (err * 0.75 / 0.05).sqrt().ceil().clamp(1.0, 500.0);
        for i in 1..n as usize {
            let t = i as f64 / n;
            let u = 1.0 - t;
            let k = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            self.poner(k[0] * a.0 + k[1] * b.0 + k[2] * c.0 + k[3] * d.0, k[0] * a.1 + k[1] * b.1 + k[2] * c.1 + k[3] * d.1);
        }
        self.poner(d.0, d.1);
    }

    /// Operador que acaba un path. `regla` es la del relleno: `Some(true)` si es par-impar.
    fn pintar(&mut self, regla: Option<bool>, trazo: bool) {
        let (a, b, n0) = (self.ini, self.t.subs.len() as u32, self.t.piezas.len());
        // El primero se apunta aunque esté vacío: puede acabar un path del trozo anterior.
        let primero = self.primero.is_none();
        let lleno = if self.con_poli && (regla.is_some() || self.e.recorta.is_some()) { self.cerrar_lejanos(a, b) } else { (a, b) };
        let (regla_r, trazo_liso) = (regla.or(self.e.recorta), !(trazo && self.e.guion.is_some()));
        let girado = regla_r.is_some() && regla != Some(true) && self.e.recorta != Some(true) && trazo_liso && self.orientar(lleno.0, lleno.1);
        let lleno = if regla_r.is_some() { self.alargar(lleno.0, lleno.1) } else { lleno };
        if b > a || primero {
            if primero && (self.e.patron_r.is_some() || self.e.patron_t.is_some()) {
                // Dentro del patrón se interpretan otros paths: que ninguno pase por el primero.
                self.primero = Some(Primero { subs: a..b, piezas: n0..n0, indivisible: true });
            }
            if let Some(par) = regla {
                self.pieza(if par { Tipo::RellenoPar } else { Tipo::Relleno }, lleno.0, lleno.1);
            }
            if trazo {
                self.trazar(a, b);
            }
        }
        if primero {
            let indivisible = self.primero.is_some() || self.e.recorta.is_some() || self.con_poli || girado || lleno != (a, b) || (trazo && (regla.is_some() || self.e.guion.is_some()));
            self.primero = Some(Primero { subs: a..b, piezas: n0..self.t.piezas.len(), indivisible });
        }
        if let Some(par) = self.e.recorta.take() {
            self.recortar(lleno.0, lleno.1, par);
        }
        self.olvidar_path();
    }
    fn olvidar_path(&mut self) {
        self.ini = self.t.subs.len() as u32;
        self.hay_punto = false;
        self.con_poli = false;
        self.poli.clear();
    }

    fn recorte_actual(&mut self) -> u32 {
        if let Some(i) = self.idx_recorte {
            return i;
        }
        let i = self.e.recorte.as_ref().map_or(0, |r| {
            self.t.recortes.push(r.clone());
            self.t.recortes.len() as u32
        });
        self.idx_recorte = Some(i);
        i
    }
    fn pieza(&mut self, tipo: Tipo, a: u32, b: u32) {
        let patron = if tipo == Tipo::Trazo { &self.e.patron_t } else { &self.e.patron_r };
        if let Some(p) = patron.clone() {
            if let Err(e) = self.pieza_con_patron(&p, tipo, a, b) {
                (self.perdido, self.fallo) = (true, Some(e));
            }
            return;
        }
        self.pieza_lisa(tipo, a, b);
    }
    fn pieza_lisa(&mut self, tipo: Tipo, a: u32, b: u32) {
        let efecto = self.efecto_actual();
        let recorte = self.recorte_actual();
        let trazo = tipo == Tipo::Trazo;
        let estilo = if trazo { self.estilo_actual(1.0) } else { 0 };
        let (c, alfa, bit) = if trazo { (self.e.trazo, self.e.alfa_t, her::TRAZO) } else { (self.e.relleno, self.e.alfa_r, her::RELLENO) };
        let h = self.e.her & bit;
        if h != 0 {
            self.parches.push(self.t.piezas.len() as u32);
        }
        self.t.piezas.push(Pieza { tipo, her: h, a, b, color: [c[0], c[1], c[2], alfa], estilo, recorte, pintura: 0, efecto });
    }
    fn estilo_actual(&mut self, tono: f32) -> u32 {
        if let Some(i) = self.estilo {
            return i;
        }
        let e = &self.e;
        let l = [e.ctm[0], e.ctm[1], e.ctm[2], e.ctm[3]];
        self.t.estilos.push(Estilo { l, ancho: e.ancho, tapa: e.tapa, junta: e.junta, inglete: e.inglete, tono, a: 0, b: 0, her: e.her & her::ANCHO != 0 });
        let i = self.t.estilos.len() as u32 - 1;
        self.estilo = Some(i);
        i
    }

    fn guiones(&mut self, tramos: Vec<f64>, fase: f64) {
        self.estilo = None;
        let total: f64 = tramos.iter().sum();
        self.e.guion = (total > 0.0 && total.is_finite()).then(|| Arc::new(Guion { tramos, fase }));
    }
    fn trazar(&mut self, a: u32, b: u32) {
        let Some((a, b)) = self.contorno_enorme(a, b) else {
            let (a, b) = self.con_guiones(a, b);
            let (a, b) = self.alargar_trazo(a, b);
            return self.pieza(Tipo::Trazo, a, b);
        };
        let (a, b) = self.alargar(a, b);
        // Pasa a ser un relleno, con todo lo demás del trazo.
        let e = self.e.clone();
        (self.e.relleno, self.e.alfa_r, self.e.patron_r) = (e.trazo, e.alfa_t, e.patron_t.clone());
        self.e.her = e.her & !her::RELLENO | if e.her & her::TRAZO != 0 { her::RELLENO } else { 0 };
        self.perdido |= e.her & her::TRAZO != 0; // el parche sería del color equivocado
        self.pieza(Tipo::Relleno, a, b);
        self.e = e;
    }
    /// Aplica los guiones a los subtrazados `a..b`: devuelve los que hay que trazar.
    fn con_guiones(&mut self, a: u32, b: u32) -> (u32, u32) {
        let Some(g) = self.e.guion.clone() else { return (a, b) };
        self.estilo = None;
        let mut tramos = g.tramos.clone();
        if tramos.len() % 2 == 1 {
            tramos.extend_from_within(..);
        }
        let total: f64 = tramos.iter().sum();
        let m = self.e.ctm;
        let det = m[0] * m[3] - m[1] * m[2];
        // Una cota de lo que mide un periodo en pantalla.
        let escala = m[0].hypot(m[1]).hypot(m[2].hypot(m[3]));
        // Fuera de la página, dejando sitio para la pluma, no hace falta partir nada.
        let margen = 2.0 + self.e.ancho * escala * self.e.inglete.max(2.0);
        let (w, h) = (self.cx.w as f64 + margen, self.cx.h as f64 + margen);
        // Longitud de un segmento en unidades del contenido, y entre qué dos puntos de ella se ve.
        let medir = |p: (f64, f64), q: (f64, f64)| {
            let (dx, dy) = (q.0 - p.0, q.1 - p.1);
            let largo = ((dx * m[3] - dy * m[2]) / det).hypot((dy * m[0] - dx * m[1]) / det);
            let (mut t0, mut t1) = (0f64, 1f64);
            for (o, d, lim) in [(p.0, dx, w), (p.1, dy, h)] {
                if d != 0.0 {
                    let (u, v) = ((-margen - o) / d, (lim - o) / d);
                    (t0, t1) = (t0.max(u.min(v)), t1.min(u.max(v)));
                } else if o < -margen || o > lim {
                    t1 = -1.0;
                }
            }
            if t0 < t1 { (largo, t0 * largo, t1 * largo) } else { (largo, largo, -1.0) }
        };
        let tono = total * escala < PERIODO_MINIMO || {
            let mut n = 0.0;
            for p in self.poli.windows(2).filter(|p| !p[1].0) {
                let (largo, v0, v1) = medir((p[0].1, p[0].2), (p[1].1, p[1].2));
                // Con una longitud así, sumarle un guion ya no la cambia.
                n += if largo / total > 1e12 { f64::INFINITY } else { (v1 - v0).max(0.0) / total * tramos.len() as f64 };
            }
            n > MAX_GUIONES
        };
        if tono {
            let ini = self.t.segmentos.len() as u32;
            for p in self.poli.windows(2).filter(|p| !p[1].0) {
                self.t.segmentos.push([[p[0].1, p[0].2], [p[1].1, p[1].2]]);
            }
            let i = self.estilo_actual((tramos.iter().step_by(2).sum::<f64>() / total) as f32);
            let e = &mut self.t.estilos[i as usize];
            (e.a, e.b) = (ini, self.t.segmentos.len() as u32);
            return (a, b);
        }
        let poli = std::mem::take(&mut self.poli);
        let nuevo = self.t.subs.len() as u32;
        let (mut i, mut resto, mut dentro, mut previo) = (0, 0.0, false, (0.0, 0.0));
        for &(empieza, x, y) in &poli {
            if empieza {
                // Cada subtrazado empieza otra vez por la fase.
                let mut f = g.fase.rem_euclid(total);
                i = 0;
                while f >= tramos[i] && i + 1 < tramos.len() {
                    f -= tramos[i];
                    i += 1;
                }
                (resto, dentro, previo) = ((tramos[i] - f).max(0.0), false, (x, y));
                continue;
            }
            let (dx, dy) = (x - previo.0, y - previo.1);
            // Lo que no se ve se salta de golpe.
            let (largo, v0, v1) = medir(previo, (x, y));
            let mut s = 0.0;
            if largo > 0.0 && largo.is_finite() {
                loop {
                    if s < v0 || s > v1 {
                        // Periodos enteros que no se ven: la fase queda igual.
                        let vueltas = (((if s < v0 { v0 } else { largo }) - s) / total).floor() - 1.0;
                        if vueltas > 0.0 {
                            s += vueltas * total;
                            dentro = false;
                        }
                    }
                    let en = |s: f64| (previo.0 + dx * (s / largo).min(1.0), previo.1 + dy * (s / largo).min(1.0));
                    let pinta = i % 2 == 0;
                    if pinta && !dentro {
                        let q = en(s);
                        self.empezar_suelto(q.0, q.1);
                        dentro = true;
                    }
                    let paso = resto.min(largo - s);
                    s += paso;
                    resto -= paso;
                    if pinta {
                        let q = en(s);
                        self.poner_suelto(q.0, q.1);
                    }
                    if resto > 0.0 {
                        break; // el segmento acaba a mitad de un tramo
                    }
                    i = (i + 1) % tramos.len();
                    (resto, dentro) = (tramos[i], false);
                    if s >= largo {
                        break;
                    }
                }
            }
            previo = (x, y);
        }
        (nuevo, self.t.subs.len() as u32)
    }

    fn recortar(&mut self, a: u32, b: u32, par: bool) {
        let previa = self.e.recorte.as_ref().map_or([0, 0, self.cx.w as i32, self.cx.h as i32], |r| r.caja);
        let en = |i: u32| self.t.subs.get(i as usize).map_or(self.t.pts.len(), |s| (s & !CERRADO) as usize);
        let p0 = en(a);
        let pts = &self.t.pts[p0..en(b)];
        let mut c = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for p in pts {
            c = [c[0].min(p[0]), c[1].min(p[1]), c[2].max(p[0]), c[3].max(p[1])];
        }
        if pts.is_empty() {
            c = [0.0; 4];
        }
        // Un rectángulo que cae en la rejilla de píxeles no necesita máscara. Los bordes de la página y lo que queda
        // fuera tampoco importan.
        let lim = [previa[2] as f32, previa[3] as f32];
        let entero = |i: usize| (c[i] - c[i].round()).abs() < 1.0 / 512.0 || c[i] <= previa[i % 2] as f32 && i < 2 || i >= 2 && c[i] >= lim[i % 2];
        let recto = b == a + 1 && pts.len() == 4 && es_rectangulo(pts) && (0..4).all(entero);
        // Si el borde no pasa por la zona útil, o lo tapa todo o nada.
        let vueltas = if recto { None } else { self.sin_borde(a, b, previa) };
        if let Some(n) = vueltas {
            if if par { n % 2 == 0 } else { n == 0 } {
                self.e.recorte = Some(Arc::new(Recorte { caja: [0; 4], forma: None, padre: None, mascara: OnceLock::new() }));
                self.idx_recorte = None;
            }
            return;
        }
        let caja = if recto { c.map(|v| v.round() as i32) } else { [c[0].floor() as i32, c[1].floor() as i32, c[2].ceil() as i32, c[3].ceil() as i32] };
        let caja = [caja[0].max(previa[0]), caja[1].max(previa[1]), caja[2].min(previa[2]), caja[3].min(previa[3])];
        let forma = (!recto && !pts.is_empty()).then(|| Contorno {
            pts: pts.to_vec(),
            subs: self.t.subs[a as usize..b as usize].iter().map(|s| s - p0 as u32).collect(),
            par,
        });
        self.e.recorte = Some(Arc::new(Recorte { caja, forma, padre: self.e.recorte.take(), mascara: OnceLock::new() }));
        self.idx_recorte = None;
    }

    // --------------------------------------------------------------------------------------- estado

    /// Cambia a la vez el espacio y el color.
    fn color_de(&mut self, trazo: bool, v: &[f64]) {
        if trazo {
            self.e.comp_t = v.len() as u8;
            self.e.her &= !her::ESPACIO_T;
        } else {
            self.e.comp_r = v.len() as u8;
            self.e.her &= !her::ESPACIO_R;
        }
        self.color(trazo, v);
    }
    fn color(&mut self, trazo: bool, v: &[f64]) {
        let mut f = [0f32; 4];
        f.iter_mut().zip(v).for_each(|(f, &v)| *f = v as f32);
        let c = a_rgb(&f[..v.len().min(4)]);
        if self.sin_color {
            return;
        }
        if trazo {
            (self.e.trazo, self.e.patron_t) = (c, None);
            self.e.her &= !her::TRAZO;
        } else {
            (self.e.relleno, self.e.patron_r) = (c, None);
            self.e.her &= !her::RELLENO;
        }
    }
    fn recurso(&self, clase: &str, nombre: &[u8]) -> Res<Obj> {
        self.cx.doc.resolver(&recurso(self.cx.doc, &self.recursos, clase, nombre)?)
    }
    /// Cuántas componentes tiene un espacio de color.
    fn espacio(&mut self, nombre: &[u8]) -> Res<usize> {
        match nombre {
            b"DeviceGray" => Ok(1),
            b"DeviceRGB" => Ok(3),
            b"DeviceCMYK" => Ok(4),
            b"Pattern" => Ok(PATRON as usize),
            n => {
                let (o, doc) = (self.recurso("ColorSpace", n)?, self.cx.doc);
                match o.lista() {
                    _ if o.es_nombre("Pattern") => Ok(PATRON as usize),
                    Some(l) if !l.is_empty() && doc.resolver(&l[0])?.es_nombre("Pattern") => {
                        Ok(PATRON as usize + if l.len() > 1 { componentes(doc, doc.resolver(&l[1])?)? } else { 0 })
                    }
                    _ => componentes(doc, o),
                }
            }
        }
    }
    fn estado_grafico(&mut self, b: &[u8]) -> Res<()> {
        let o = self.recurso("ExtGState", &b[self.nombre.0..self.nombre.1])?;
        let Some(d) = o.dic() else { return Ok(()) };
        let doc = self.cx.doc;
        for (k, v) in &d.0 {
            let v = doc.resolver(v)?;
            match (&k[..], v.num()) {
                (b"LW", Some(x)) => {
                    self.e.ancho = x.abs();
                    self.e.her &= !her::ANCHO;
                }
                (b"LC", Some(x)) => self.e.tapa = x as u8,
                (b"LJ", Some(x)) => self.e.junta = x as u8,
                (b"ML", Some(x)) => self.e.inglete = x,
                (b"ca", Some(x)) => self.e.alfa_r = x.clamp(0.0, 1.0) as f32,
                (b"CA", Some(x)) => self.e.alfa_t = x.clamp(0.0, 1.0) as f32,
                (b"D", _) => {
                    if let Some([t, f]) = v.lista() {
                        let (t, f) = (doc.resolver(t)?, doc.resolver(f)?.num().unwrap_or(0.0));
                        let t = t.lista().unwrap_or(&[]).iter().map(|x| Ok(doc.resolver(x)?.num().unwrap_or(0.0).max(0.0))).collect::<Res<Vec<_>>>()?;
                        self.guiones(t, f);
                    }
                }
                (b"BM", _) => {
                    let m = match v.lista() {
                        Some(l) => doc.resolver(l.first().unwrap_or(&Obj::Nulo))?,
                        None => v,
                    };
                    self.e.mezcla = modo_de_mezcla(&m);
                }
                (b"SMask", _) => {
                    self.e.mascara = match v.dic() {
                        Some(d) => Some(Arc::new(self.mascara_suave(d)?)),
                        None => None,
                    }
                }
                (b"Font", _) => return error("Galgo todavía no acepta fuentes en ExtGState"),
                _ => {}
            }
        }
        (self.estilo, self.idx_efecto) = (None, None);
        Ok(())
    }

    // ---------------------------------------------------------------------------------------- texto

    fn buscar_fuente(&self, nombre: &[u8]) -> Res<&'static Fuente> {
        let o = self.recurso("Font", nombre)?;
        let Some(d) = o.dic() else { return error("fuente inexistente") };
        let doc = self.cx.doc;
        let base = match doc.get(d, "BaseFont")? {
            Obj::Nombre(n) => String::from_utf8_lossy(&n).into_owned(),
            _ => String::new(),
        };
        let estandar = doc.get(d, "Subtype")?.es_nombre("Type1") && !d.tiene("FontDescriptor") && !d.tiene("Widths");
        if estandar && base == "Helvetica" && doc.get(d, "Encoding")?.es_nombre("WinAnsiEncoding") {
            return Ok(Fuente::helvetica());
        }
        error(format!("Galgo todavía no dibuja la fuente {base}"))
    }
    fn colocar_texto(&mut self, m: Matriz) {
        (self.e.tm, self.e.tlm) = (m, m);
        self.e.her &= !her::TEXTO;
    }
    #[inline(always)]
    fn linea_de_texto(&mut self, x: f64, y: f64) {
        self.deps |= self.e.her & her::TEXTO;
        self.e.tlm = componer(&[1.0, 0.0, 0.0, 1.0, x, y], &self.e.tlm);
        self.e.tm = self.e.tlm;
    }
    /// Tj y TJ: lo que hay en `arreglo`.
    fn mostrar(&mut self) -> Res<()> {
        if self.e.her & her::FUENTE != 0 {
            self.deps |= her::FUENTE;
        }
        let Some(f) = self.e.fuente else { return error("texto sin fuente") };
        if self.e.modo > 3 {
            return error("Galgo todavía no recorta con texto");
        }
        let (c, [tc, tw, tz, _, ts]) = (self.e.cuerpo, self.e.texto);
        self.deps |= self.e.her & her::TEXTO;
        let trm = componer(&self.e.tm, &self.e.ctm);
        // De cuerpos a píxeles, y lo que se mueve la pantalla por cada unidad de avance.
        let m = [c * tz * trm[0], c * tz * trm[1], c * trm[2], c * trm[3], ts * trm[2] + trm[4], ts * trm[3] + trm[5]];
        let u = (trm[0], trm[1]);
        let det = (m[0] * m[3] - m[1] * m[2]).abs();
        let menudo = det < CUERPO_MINIMO * CUERPO_MINIMO && self.e.patron_r.is_none();
        let visible = self.e.modo != 3;
        let (sub0, caja0) = (self.t.subs.len() as u32, self.t.cajas.len() as u32);
        let mut x = 0.0f64; // avance acumulado, en el espacio de texto
        let arreglo = std::mem::take(&mut self.arreglo);
        for el in &arreglo {
            let (a, b) = match *el {
                Elem::Num(v) => {
                    x -= v / 1000.0 * c * tz;
                    continue;
                }
                Elem::Cad(a, b) => (a as usize, b as usize),
            };
            if menudo && visible {
                x = self.cajas_de_texto(f, a, b, x, &m, u, det);
                continue;
            }
            for i in a..b {
                let ch = self.letras[i];
                let g = &f.glifos[ch as usize];
                let (dx, dy) = (m[4] + u.0 * x, m[5] + u.1 * x);
                for k in g.contornos.iter().filter(|_| visible) {
                    for (j, p) in k.iter().enumerate() {
                        let (px, py) = (p[0] as f64, p[1] as f64);
                        let (px, py) = (px * m[0] + py * m[2] + dx, px * m[1] + py * m[3] + dy);
                        if j == 0 {
                            self.empezar(px, py);
                        } else {
                            self.poner(px, py);
                        }
                    }
                    self.cerrar();
                }
                x += (g.avance as f64 * c + tc + if ch == b' ' { tw } else { 0.0 }) * tz;
            }
        }
        self.arreglo = arreglo;
        self.e.tm = componer(&[1.0, 0.0, 0.0, 1.0, x, 0.0], &self.e.tm);
        if self.t.cajas.len() as u32 > caja0 {
            self.pieza_de_cajas(caja0);
        }
        let n = self.t.subs.len() as u32;
        if n > sub0 {
            if matches!(self.e.modo, 0 | 2) {
                self.pieza(Tipo::Relleno, sub0, n);
            }
            if matches!(self.e.modo, 1 | 2) {
                self.trazar(sub0, n);
            }
            self.olvidar_path(); // dentro de BT no puede haber un path a medias
        }
        Ok(())
    }
    /// Letras más pequeñas que un píxel: cajas de hasta un píxel de largo con la tinta que les toca.
    #[inline(always)]
    fn cajas_de_texto(&mut self, f: &Fuente, a: usize, b: usize, mut x: f64, m: &Matriz, u: (f64, f64), det: f64) -> f64 {
        let (c, [tc, tw, tz, ..]) = (self.e.cuerpo, self.e.texto);
        let largo_max = 1.0 / (u.0 * u.0 + u.1 * u.1).sqrt();
        let (mut x0, mut tinta, mut y0, mut y1) = (x, 0.0f32, f32::MAX, f32::MIN);
        let cajas = &mut self.t.cajas;
        // x en el espacio de texto, y en cuerpos.
        let mut poner = |x0: f64, x1: f64, y0: f32, y1: f32, tinta: f32| {
            let (y0, alto) = (y0 as f64, (y1 - y0) as f64);
            let (bx, by) = (u.0 * (x1 - x0), u.1 * (x1 - x0));
            let (dx, dy) = (m[2] * alto, m[3] * alto);
            let px = m[4] + u.0 * x0 + m[2] * y0 + bx.min(0.0) + dx.min(0.0);
            let py = m[5] + u.1 * x0 + m[3] * y0 + by.min(0.0) + dy.min(0.0);
            let (w, h) = (bx.abs() + dx.abs(), by.abs() + dy.abs());
            if w * h > 0.0 && px.abs() < LEJOS && py.abs() < LEJOS {
                let cob = (tinta as f64 * det / (w * h)).min(1.0) as f32;
                cajas.push(Caja { x0: px as f32, y0: py as f32, x1: (px + w) as f32, y1: (py + h) as f32, cob });
            }
        };
        for &ch in &self.letras[a..b] {
            let g = &f.glifos[ch as usize];
            let fin = x + (g.avance as f64 * c + tc + if ch == b' ' { tw } else { 0.0 }) * tz;
            if g.tinta > 0.0 {
                if tinta > 0.0 && (fin - x0).abs() > largo_max {
                    poner(x0, x, y0, y1, tinta);
                    (tinta, y0, y1) = (0.0, f32::MAX, f32::MIN);
                }
                if tinta == 0.0 {
                    x0 = x;
                }
                tinta += g.tinta;
                (y0, y1) = (y0.min(g.caja[1]), y1.max(g.caja[3]));
            }
            x = fin;
        }
        if tinta > 0.0 {
            poner(x0, x, y0, y1, tinta);
        }
        x
    }
    /// Las cajas desde `a`. Si la pieza anterior también son cajas y del mismo color, se alarga.
    fn pieza_de_cajas(&mut self, a: u32) {
        let n = self.t.cajas.len() as u32;
        let (c, h, recorte, efecto) = (self.e.relleno, self.e.her & her::RELLENO, self.recorte_actual(), self.efecto_actual());
        let color = [c[0], c[1], c[2], self.e.alfa_r];
        match self.t.piezas.last_mut() {
            Some(p) if (p.tipo, p.b, p.color, p.her, p.recorte, p.efecto) == (Tipo::Cajas, a, color, h, recorte, efecto) => p.b = n,
            _ => self.pieza(Tipo::Cajas, a, n),
        }
    }

    // --------------------------------------------------------------------------------- formularios

    /// Cómo se leen las muestras de una imagen. Con `gris`, la de una máscara.
    fn muestras(&self, fl: &Flujo, gris: bool) -> Res<Muestras> {
        let doc = self.cx.doc;
        let d = &fl.dic;
        let lado = |k| match doc.get(d, k)?.num() {
            Some(v) if (1.0..=1e9).contains(&v) => Ok(v as usize),
            _ => error("tamaño de imagen inválido"),
        };
        let (w, h) = (lado("Width")?, lado("Height")?);
        let plantilla = doc.get(d, "ImageMask")? == Obj::Bool(true);
        let bits = if plantilla { 1 } else { doc.get(d, "BitsPerComponent")?.ent().unwrap_or(8) };
        if !matches!(bits, 1 | 2 | 4 | 8 | 16) {
            return error("bits por componente inválidos");
        }
        let cs = if plantilla { Obj::Nulo } else { doc.get(d, "ColorSpace")? };
        let mut paleta = None;
        let n = match &cs {
            _ if plantilla => 1,
            Obj::Lista(l) if l.len() >= 4 && doc.resolver(&l[0])?.es_nombre("Indexed") => {
                let k = componentes(doc, doc.resolver(&l[1])?)?;
                let t = match doc.resolver(&l[3])? {
                    Obj::Cadena(c) => c.to_vec(),
                    Obj::Flujo(f) => doc.datos(&f)?,
                    _ => return error("paleta inválida"),
                };
                let color = |c: &[u8]| {
                    let mut v = [0f32; 4];
                    v.iter_mut().zip(c).for_each(|(v, &c)| *v = c as f32 / 255.0);
                    a_rgb(&v[..k]).map(|v| (v * 255.0 + 0.5) as u8)
                };
                paleta = Some(t.chunks_exact(k).map(color).collect());
                1
            }
            _ => componentes(doc, cs)?,
        };
        if gris && (n != 1 || paleta.is_some()) {
            return error("la máscara de una imagen no es gris");
        }
        let max = if paleta.is_some() { ((1u32 << bits) - 1) as f32 } else { 1.0 };
        let decode = decode(&doc.get(d, "Decode")?, n, [0.0, max]);
        Ok(Muestras { flujo: fl.clone(), w, h, bits: bits as usize, n, decode, paleta, clave: None })
    }
    fn imagen(&mut self, fl: &Flujo) -> Res<()> {
        let doc = self.cx.doc;
        // En una plantilla, o en una máscara, se pinta donde la muestra vale 0.
        let invertir = |mut m: Muestras| {
            m.decode.iter_mut().for_each(|d| *d = [1.0 - d[0], 1.0 - d[1]]);
            m
        };
        let m = self.muestras(fl, false)?;
        let (color, alfa) = if doc.get(&fl.dic, "ImageMask")? == Obj::Bool(true) {
            (None, Some(invertir(m)))
        } else {
            let alfa = match (doc.get(&fl.dic, "SMask")?, doc.get(&fl.dic, "Mask")?) {
                (Obj::Flujo(s), _) if s.dic.tiene("Matte") => return error("Galgo todavía no conoce /Matte"),
                (Obj::Flujo(s), _) => Some(self.muestras(&s, true)?),
                (_, Obj::Flujo(s)) => Some(invertir(self.muestras(&s, true)?)),
                (_, Obj::Lista(l)) if l.len() >= 2 * m.n => {
                    let v = |i: usize| l[i].ent().unwrap_or(0).clamp(0, u32::MAX as i64) as u32;
                    let clave = (0..m.n).map(|i| [v(2 * i), v(2 * i + 1)]).collect();
                    Some(Muestras { clave: Some(clave), ..self.muestras(fl, false)? })
                }
                _ => None,
            };
            (Some(m), alfa)
        };
        self.perder_path();
        let m = self.e.ctm;
        let det = m[0] * m[3] - m[1] * m[2];
        if !(m.iter().all(|v| v.is_finite()) && (1e-100..1e100).contains(&det.abs())) {
            return Ok(());
        }
        let a = self.ini;
        self.rectangulo(0.0, 0.0, 1.0, 1.0);
        let plantilla = color.is_none() && self.e.patron_r.is_some();
        if plantilla {
            return error("Galgo todavía no pinta plantillas con patrones");
        }
        self.pieza_pintada(Tipo::Relleno, a, a + 1, Pintura::Imagen(Imagen { color, alfa, m, lista: OnceLock::new() }));
        self.olvidar_path();
        Ok(())
    }

    fn formulario(&mut self, b: &[u8]) -> Res<()> {
        let o = self.recurso("XObject", &b[self.nombre.0..self.nombre.1])?;
        let Obj::Flujo(fl) = &o else { return Ok(()) };
        if self.cx.doc.get(&fl.dic, "Subtype")?.es_nombre("Image") {
            return self.imagen(fl);
        }
        self.forma(fl)
    }
}

/// Un recurso, tal como está en su diccionario.
fn recurso(doc: &Documento, recursos: &Obj, clase: &str, nombre: &[u8]) -> Res<Obj> {
    // Los nombres pueden llevar escapes #xx.
    let hex = |c: Option<&u8>| c.and_then(|&c| (c as char).to_digit(16));
    let (mut n, mut i) = (Vec::with_capacity(nombre.len()), 0);
    while i < nombre.len() {
        match (nombre[i], hex(nombre.get(i + 1)), hex(nombre.get(i + 2))) {
            (b'#', Some(a), Some(b)) => {
                n.push((a * 16 + b) as u8);
                i += 3;
            }
            (c, ..) => {
                n.push(c);
                i += 1;
            }
        }
    }
    let Some(r) = recursos.dic() else { return Ok(Obj::Nulo) };
    let d = doc.get(r, clase)?;
    Ok(d.dic().and_then(|d| d.0.iter().rev().find(|(k, _)| **k == n[..])).map_or(Obj::Nulo, |(_, v)| v.clone()))
}

/// Cuántas componentes tiene un espacio de color.
pub fn componentes(doc: &Documento, o: Obj) -> Res<usize> {
    let familia = match &o {
        Obj::Lista(l) if !l.is_empty() => doc.resolver(&l[0])?,
        o => o.clone(),
    };
    for (n, k) in [("DeviceGray", 1), ("CalGray", 1), ("DeviceRGB", 3), ("CalRGB", 3), ("DeviceCMYK", 4)] {
        if familia.es_nombre(n) {
            return Ok(k);
        }
    }
    if let (true, Obj::Lista(l)) = (familia.es_nombre("ICCBased"), &o) {
        let p = doc.resolver(l.get(1).unwrap_or(&Obj::Nulo))?;
        if let Some(n @ (1 | 3 | 4)) = p.dic().map_or(Ok(Obj::Nulo), |d| doc.get(d, "N"))?.ent() {
            return Ok(n as usize);
        }
    }
    error("Galgo todavía no conoce ese espacio de color")
}

fn modo_de_mezcla(o: &Obj) -> Modo {
    use Modo::*;
    let todos = [Multiply, Screen, Overlay, Darken, Lighten, ColorDodge, ColorBurn, HardLight, SoftLight, Difference, Exclusion, Hue, Saturation, Color, Luminosity];
    // Uno desconocido es como si no estuviera.
    todos.into_iter().find(|m| o.es_nombre(&format!("{m:?}"))).unwrap_or(Normal)
}

/// Cuatro puntos que forman un rectángulo paralelo a los ejes.
#[inline(always)]
pub fn es_rectangulo(p: &[[f32; 2]]) -> bool {
    (p[0][1] == p[1][1] && p[1][0] == p[2][0] && p[2][1] == p[3][1] && p[3][0] == p[0][0])
        || (p[0][0] == p[1][0] && p[1][1] == p[2][1] && p[2][0] == p[3][0] && p[3][1] == p[0][1])
}

#[cfg(test)]
mod pruebas {
    use super::*;
    #[test]
    fn numeros_rapidos() {
        for t in ["0", "7", "1234567", "12345678", "-12.5", "+.5", "-.0000004", "13963.50000", "0.0000018676630", "4.", "999999999999.25", "1.2345678"] {
            let mut b = t.as_bytes().to_vec();
            b.extend([b' '; 24]);
            assert_eq!(leer_numero(&b, 0), (t.parse::<f64>().unwrap(), t.len()), "{t}");
        }
        for t in ["-", ".", "1.2.3", "--4", "5x", "1e5"] {
            let mut b = t.as_bytes().to_vec();
            b.extend([b' '; 24]);
            assert_eq!(leer_numero(&b, 0), (0.0, t.len()), "{t}");
        }
    }
    #[test]
    fn numeros_seguidos() {
        // Contra lo de siempre: leer uno, y luego ver si detrás hay un blanco.
        let piezas: [&[u8]; 16] = [b"1", b"-2.5", b"13963.50000", b"+.5", b"1234567890.12345", b"12345678901234567", b"5x", b"1.2.3", b"-", b".", b"7", b" ", b"\n", b"\x01", b"[", b"/"];
        let mut azar = 12345u64;
        for _ in 0..20000 {
            let mut b = Vec::new();
            for _ in 0..12 {
                azar = azar.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                b.extend_from_slice(piezas[(azar >> 60) as usize]);
            }
            let n = b.len();
            b.extend([b' '; MARGEN]);
            let mut p = 0;
            while p < n {
                if clase(&b, p) != NUMERO {
                    p += 1;
                    continue;
                }
                let (mut a, mut q) = (Vec::new(), p);
                while q < n && clase(&b, q) == NUMERO {
                    let (v, r) = leer_numero(&b, q);
                    a.push(v);
                    q = r + (clase(&b, r) == BLANCO) as usize;
                }
                let mut c = Vec::new();
                assert_eq!(numeros(&b, p, n, |v| c.push(v)), q, "{:?}", String::from_utf8_lossy(&b[..n]));
                assert_eq!(a, c);
                p = q;
            }
        }
    }
    #[test]
    fn puntos_seguros() {
        fn f(t: &str) -> Option<&str> {
            let b = [t.as_bytes(), &[b' '; MARGEN]].concat();
            punto_seguro(&b, t.len()).map(|p| &t[p..])
        }
        assert_eq!(f("00 l\n1 2 m 3 4 l"), Some("1 2 m 3 4 l"));
        assert_eq!(f("0 1 2 3 4 5 re f "), Some("2 3 4 5 re f "));
        assert_eq!(f("1 2 l 3 4 l h 5 6 l "), Some(" 5 6 l "));
        assert_eq!(f("/F 1 Tf (a) Tj ET BT "), Some(" BT "));
        assert_eq!(f("1 2 l 3 4 l 5 6 l"), None);
    }
}
