//! Árbol de páginas (7.7.3): la página `n`, con lo que hereda.
//!
//! Lo normal es bajar por `/Kids` guiándose por `/Count`. En un árbol degenerado, con tantos niveles como páginas
//! y los nodos repartidos al azar en object streams, ese camino obliga a descomprimirlos todos: en cuanto se nota,
//! se indexan en paralelo los nodos de todo el documento.
//!
//! Seguir el índice también es lento si hay un millón de saltos a sitios al azar de la memoria, cada uno
//! dependiente del anterior. Por eso se eligen unos miles de nodos repartidos por el árbol y, desde todos a la
//! vez, se avanza mientras no haya bifurcaciones hasta dar con otro nodo elegido. Quedan atajos que se saltan
//! cientos de niveles recordando lo que se hereda por el camino.
use crate::documento::{error, Contenedor, Documento, Res, Taller};
use crate::hilos::paralelo;
use crate::objeto::{Dic, Fallo, Lexer, Obj};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

/// Object streams que se toleran en una bajada normal antes de indexar.
const PACIENCIA: usize = 16;
/// Con más objetos que estos no se indexa: la tabla ocuparía más de 1 GB, y lo más probable es que mienta la xref.
const MAX_OBJETOS: usize = 1 << 28;
/// Nodos elegidos para los atajos, más o menos.
const ELEGIDOS: usize = 8192;
/// Recorridos entrelazados en cada hilo: mientras uno espera a la memoria avanzan los demás.
const A_LA_VEZ: usize = 16;

const HEREDABLES: [&str; 4] = ["MediaBox", "CropBox", "Rotate", "Resources"];

pub struct Pagina {
    pub dic: Obj,
    /// Normalizadas: x0 < x1, y0 < y1.
    pub mediabox: [f64; 4],
    pub cropbox: [f64; 4],
    /// 0, 90, 180 o 270, en el sentido de las agujas del reloj.
    pub rotar: u32,
    pub recursos: Obj,
    pub unidad: f64,
}
impl Pagina {
    /// Ancho y alto en puntos, como se ve: recortada, girada y con /UserUnit.
    pub fn tamano(&self) -> (f64, f64) {
        let c = self.cropbox;
        let (w, h) = ((c[2] - c[0]) * self.unidad, (c[3] - c[1]) * self.unidad);
        if self.rotar % 180 == 0 { (w, h) } else { (h, w) }
    }
}

/// Los nodos del árbol que hay en object streams. Cada registro de `pozo` es: /Count, banderas y número de hijos,
/// y los hijos.
pub struct Indice {
    /// Por número de objeto: posición de su registro más uno, o 0 si no es un nodo conocido.
    reg: Vec<AtomicU32>,
    pozo: Vec<u32>,
    /// Seguidos en memoria y enlazados entre sí: recorrerlos todos cuesta microsegundos.
    atajos: Vec<Atajo>,
    /// Posición en `atajos` del que sale de cada nodo elegido.
    elegidos: HashMap<u32, u32>,
    nodos: usize,
}
const NINGUNO: u32 = u32::MAX;
const ELEGIDO: u32 = 1 << 31;
const HIJOS: u32 = (1 << 24) - 1;

#[derive(Clone, Copy)]
struct Atajo {
    destino: u32,
    /// Páginas que quedan antes del destino, y las que tiene él.
    antes: u32,
    paginas: u32,
    /// El atajo que sale del destino, o `NINGUNO`.
    sig: u32,
    /// El último nodo del tramo que define cada atributo heredable, o 0.
    define: [u32; 4],
}

impl Lexer<'_> {
    /// Recorre un nodo /Pages sin reservar memoria y añade su registro a `sal`. `None` si no es un nodo o si
    /// tiene algo que obliga a mirarlo despacio.
    fn nodo(&mut self, sal: &mut Vec<u32>) -> Result<Option<()>, Fallo> {
        self.saltar_blancos();
        if !self.d[self.p..].starts_with(b"<<") {
            return Ok(None);
        }
        self.p += 2;
        let base = sal.len();
        sal.extend([0, 0]);
        let (mut cuenta, mut kids, mut banderas, mut es_pagina) = (None, false, 0u32, false);
        loop {
            self.saltar_blancos();
            match self.d.get(self.p).ok_or(Fallo::Falta)? {
                b'>' => break,
                b'/' => self.p += 1,
                _ => return Err(Fallo::Sintaxis),
            }
            match self.palabra()? {
                b"Count" => cuenta = Some(self.natural()?),
                b"Kids" => {
                    self.saltar_blancos();
                    if self.d.get(self.p) != Some(&b'[') || kids {
                        return Ok(None);
                    }
                    self.p += 1;
                    kids = true;
                    loop {
                        self.saltar_blancos();
                        if self.d.get(self.p) == Some(&b']') {
                            self.p += 1;
                            break;
                        }
                        let n = self.natural()?;
                        self.natural()?;
                        if !self.clave(b"R")? || n > u32::MAX as u64 {
                            return Ok(None);
                        }
                        sal.push(n as u32);
                    }
                }
                b"Type" => {
                    self.saltar_blancos();
                    self.p += 1;
                    es_pagina = self.palabra()? != b"Pages";
                }
                k => {
                    if let Some(i) = HEREDABLES.iter().position(|h| h.as_bytes() == k) {
                        banderas |= 1 << (24 + i);
                    }
                    self.saltar_valor()?;
                }
            }
        }
        let n = sal.len() - base - 2;
        match cuenta {
            Some(c) if kids && !es_pagina && c <= u32::MAX as u64 && n <= HIJOS as usize => {
                sal[base] = c as u32;
                sal[base + 1] = banderas | n as u32;
                Ok(Some(()))
            }
            _ => Ok(None),
        }
    }
    /// Salta el valor de una clave: hasta la `/` o el `>>` que cierran su nivel.
    fn saltar_valor(&mut self) -> Result<(), Fallo> {
        self.saltar_blancos();
        match self.d.get(self.p).ok_or(Fallo::Falta)? {
            b'/' => {
                self.p += 1;
                self.palabra()?;
            }
            // Números sueltos, referencias y palabras clave.
            c if c.is_ascii_alphanumeric() || b"+-.".contains(c) => loop {
                self.palabra()?;
                self.saltar_blancos();
                if !self.d.get(self.p).is_some_and(|c| c.is_ascii_alphanumeric()) {
                    break;
                }
            },
            b'[' => {
                // Listas sencillas, como las cajas; con algo anidado, el analizador de verdad.
                let a = self.p;
                let fin = self.d[a..].iter().position(|c| b"]<(%".contains(c)).ok_or(Fallo::Falta)?;
                if self.d[a + fin] == b']' && !self.d[a + 1..a + fin].contains(&b'[') {
                    self.p = a + fin + 1;
                } else {
                    self.objeto()?;
                }
            }
            _ => {
                self.objeto()?;
            }
        }
        Ok(())
    }
}

/// Posiciones de `/Kids` en los datos.
fn buscar_kids(d: &[u8], mut f: impl FnMut(usize)) {
    for (b, t) in d.chunks(64).enumerate() {
        // Este bucle lo vectoriza el compilador; casi ningún bloque tiene una K.
        if t.iter().fold(false, |a, &c| a | (c == b'K')) {
            for i in (b * 64..b * 64 + t.len()).filter(|&i| d[i] == b'K') {
                if i > 0 && d[i - 1] == b'/' && d[i..].starts_with(b"Kids") {
                    f(i - 1);
                }
            }
        }
    }
}

impl Indice {
    fn construir(doc: &Documento) -> Option<Indice> {
        let n = doc.num_objetos() as usize;
        if n > MAX_OBJETOS {
            return None;
        }
        let flujos = doc.numeros_de_contenedores();
        let reg: Vec<AtomicU32> = {
            // Memoria a cero que el sistema da sin tocarla.
            let v = vec![0u32; n];
            let mut v = std::mem::ManuallyDrop::new(v);
            unsafe { Vec::from_raw_parts(v.as_mut_ptr() as *mut AtomicU32, v.len(), v.capacity()) }
        };
        let pozo = Mutex::new((Vec::<u32>::new(), Vec::<u32>::new(), 0usize));
        let cupo = ELEGIDOS.div_ceil(flujos.len().max(1));
        let nuevo = || (Taller::default(), Contenedor::default(), Vec::<u32>::new(), Vec::<(u32, u32)>::new());
        paralelo(flujos.len(), nuevo, |(taller, c, sal, hechos), k| {
            let num = flujos[k];
            // Lo que no se pueda leer se queda fuera: si hace falta, la bajada normal dará el error.
            if doc.leer_contenedor(num, 0, taller, c).is_err() {
                return;
            }
            let c = &*c;
            sal.clear();
            hechos.clear();
            let ordenado = c.indice.windows(2).all(|w| w[0].1 <= w[1].1);
            let raros = !ordenado || c.datos.contains(&b'#');
            let mut anotar = |i: usize| {
                let (id, p) = c.indice[i];
                if hechos.last().is_some_and(|h| h.0 == id) {
                    return;
                }
                let antes = sal.len();
                let mut l = Lexer::nuevo(&c.datos, p as usize, true);
                let bien = matches!(l.nodo(sal), Ok(Some(())));
                let vale = || match doc.entrada(id) {
                    crate::documento::Entrada::Dentro { flujo, .. } => flujo == num,
                    _ => false,
                };
                if bien && (id as usize) < n && vale() {
                    hechos.push((id, antes as u32));
                } else {
                    sal.truncate(antes);
                }
            };
            if raros {
                // Con nombres escapados o en desorden no vale buscar el texto: se miran todos los objetos.
                (0..c.indice.len()).for_each(&mut anotar);
            } else {
                let mut i = 0;
                buscar_kids(&c.datos, |p| {
                    while i + 1 < c.indice.len() && c.indice[i + 1].1 as usize <= p {
                        i += 1;
                    }
                    if c.indice.get(i).is_some_and(|x| x.1 as usize <= p) {
                        anotar(i);
                    }
                });
            }
            let mut g = pozo.lock().unwrap();
            let base = g.0.len();
            if base + sal.len() >= u32::MAX as usize {
                return;
            }
            g.0.extend_from_slice(sal);
            // Elegidos repartidos dentro de cada object stream, y empezando en cada uno por un sitio distinto: si se
            // llenaron a la vez, los que ocupan el mismo puesto son vecinos en el árbol y dejarían huecos enormes.
            let paso = (hechos.len() / cupo).max(1);
            let desde = (k.wrapping_mul(0x9E37_79B9) >> 7) % paso;
            g.1.extend(hechos.iter().skip(desde).step_by(paso).map(|h| h.0));
            g.2 += hechos.len();
            drop(g);
            for &(id, p) in hechos.iter() {
                reg[id as usize].store((base + p as usize) as u32 + 1, Relaxed);
            }
        });
        let (pozo, elegidos, nodos) = pozo.into_inner().unwrap();
        if nodos == 0 {
            return None;
        }
        let mut x = Indice { reg, pozo, atajos: Vec::new(), elegidos: HashMap::new(), nodos };
        x.atajar(&elegidos);
        Some(x)
    }

    fn registro(&self, num: u32) -> Option<usize> {
        match self.reg.get(num as usize)?.load(Relaxed) {
            0 => None,
            p => Some(p as usize - 1),
        }
    }
    fn hijos(&self, r: usize) -> &[u32] {
        &self.pozo[r + 2..r + 2 + (self.pozo[r + 1] & HIJOS) as usize]
    }
    /// Las páginas de un hijo. Uno que no está en el índice se toma por una página; `cuadra` lo comprueba.
    fn paginas(&self, hijo: u32) -> u64 {
        self.registro(hijo).map_or(1, |r| self.pozo[r] as u64)
    }
    /// ¿Suman los hijos lo que dice /Count? Si no, el índice no conoce a alguno.
    fn cuadra(&self, r: usize) -> bool {
        self.hijos(r).iter().map(|&h| self.paginas(h)).sum::<u64>() == self.pozo[r] as u64
    }
    /// Si de los hijos de `r` solo uno es un nodo, ese hijo y las páginas que tiene delante.
    fn unico(&self, r: usize) -> Option<(u32, usize, u32)> {
        let h = self.hijos(r);
        if h.len() > 64 {
            return None;
        }
        let (mut sal, mut total) = (None, 0u64);
        for (i, &k) in h.iter().enumerate() {
            match self.registro(k) {
                None => total += 1,
                Some(q) => {
                    if sal.is_some() {
                        return None;
                    }
                    total += self.pozo[q] as u64;
                    sal = Some((k, q, i as u32));
                }
            }
        }
        sal.filter(|_| total == self.pozo[r] as u64)
    }

    fn atajar(&mut self, elegidos: &[u32]) {
        for &e in elegidos {
            if let Some(r) = self.registro(e) {
                self.pozo[r + 1] |= ELEGIDO;
            }
        }
        // Una cadena sin elegidos mucho más larga de lo normal se corta; un ciclo, también.
        let tope = self.nodos / elegidos.len().max(1) * 32 + 64;
        struct Cursor {
            origen: u32,
            num: u32,
            r: usize,
            a: Atajo,
            pasos: usize,
        }
        let sal = Mutex::new(Vec::with_capacity(elegidos.len()));
        let sig = AtomicUsize::new(0);
        let nuevo = || {
            let e = *elegidos.get(sig.fetch_add(1, Relaxed))?;
            let r = self.registro(e)?;
            Some(Cursor { origen: e, num: e, r, a: Atajo { destino: 0, antes: 0, paginas: 0, sig: NINGUNO, define: [0; 4] }, pasos: 0 })
        };
        paralelo(crate::hilos::nucleos(), || (), |_, _| {
            let mut v: Vec<Cursor> = (0..A_LA_VEZ).filter_map(|_| nuevo()).collect();
            let mut hechos = Vec::new();
            while !v.is_empty() {
                let mut i = 0;
                while i < v.len() {
                    let c = &mut v[i];
                    let paso = if c.pasos < tope { self.unico(c.r) } else { None };
                    let mut fin = paso.is_none();
                    if let Some((num, r, antes)) = paso {
                        self.heredar(c.r, c.num, &mut c.a.define);
                        c.a.antes += antes;
                        c.a.destino = num;
                        c.a.paginas = self.pozo[r];
                        c.num = num;
                        c.r = r;
                        c.pasos += 1;
                        fin = self.pozo[r + 1] & ELEGIDO != 0;
                    }
                    if fin {
                        if c.pasos > 0 {
                            hechos.push((c.origen, c.a));
                        }
                        match nuevo() {
                            Some(n) => v[i] = n,
                            None => {
                                v.swap_remove(i);
                                continue;
                            }
                        }
                    }
                    i += 1;
                }
            }
            sal.lock().unwrap().extend(hechos);
        });
        let sal = sal.into_inner().unwrap();
        self.elegidos = sal.iter().enumerate().map(|(i, x)| (x.0, i as u32)).collect();
        self.atajos = sal.into_iter().map(|x| x.1).collect();
        for a in &mut self.atajos {
            a.sig = self.elegidos.get(&a.destino).copied().unwrap_or(NINGUNO);
        }
    }

    #[inline]
    fn heredar(&self, r: usize, num: u32, define: &mut [u32; 4]) {
        let b = self.pozo[r + 1] >> 24 & 15;
        if b != 0 {
            for (i, d) in define.iter_mut().enumerate() {
                if b >> i & 1 == 1 {
                    *d = num;
                }
            }
        }
    }

    /// Baja desde `num` hasta la página `n`. Devuelve su número de objeto y quién define lo que hereda, o `None`
    /// si el índice no basta.
    fn bajar(&self, mut num: u32, n: u32) -> Option<(u32, [u32; 4])> {
        let mut define = [0u32; 4];
        let mut queda = n as u64;
        // Cada nodo se pisa una vez como mucho, salvo que haya un ciclo.
        for _ in 0..=self.nodos {
            let mut r = self.registro(num)?;
            if self.pozo[r + 1] & ELEGIDO != 0 {
                let (antes, mut k) = (num, self.elegidos.get(&num).copied().unwrap_or(NINGUNO));
                for _ in 0..self.atajos.len() {
                    let Some(a) = self.atajos.get(k as usize) else { break };
                    if queda < a.antes as u64 || queda - a.antes as u64 >= a.paginas as u64 {
                        break;
                    }
                    queda -= a.antes as u64;
                    num = a.destino;
                    for (d, &x) in define.iter_mut().zip(&a.define) {
                        if x != 0 {
                            *d = x;
                        }
                    }
                    k = a.sig;
                }
                if num != antes {
                    // El destino puede ser otro elegido cuyo atajo se pasa: se sigue desde él paso a paso.
                    r = self.registro(num)?;
                }
            }
            if !self.cuadra(r) {
                return None;
            }
            self.heredar(r, num, &mut define);
            let mut sig = None;
            for &h in self.hijos(r) {
                let k = self.paginas(h);
                if queda < k {
                    sig = Some(h);
                    break;
                }
                queda -= k;
            }
            num = sig?;
            if self.registro(num).is_none() {
                return Some((num, define));
            }
        }
        None
    }
}

impl Documento {
    fn raiz_de_paginas(&self) -> Res<(Obj, Obj)> {
        let cat = self.get(&self.trailer, "Root")?;
        let Some(cat) = cat.dic() else { return error("falta el catálogo") };
        let r = cat.get("Pages").clone();
        let o = self.resolver(&r)?;
        if o.dic().is_none() {
            return error("falta el árbol de páginas");
        }
        Ok((r, o))
    }

    pub fn num_paginas(&self) -> Res<u32> {
        let (_, o) = self.raiz_de_paginas()?;
        match self.get(o.dic().unwrap(), "Count")?.ent() {
            Some(n) if (0..=u32::MAX as i64).contains(&n) => Ok(n as u32),
            _ => error("/Count inválido en la raíz del árbol de páginas"),
        }
    }

    /// La página `n`, contando desde cero.
    pub fn pagina(&self, n: u32) -> Res<Pagina> {
        if let Some(x) = self.indice.get() {
            if let Some(p) = self.pagina_indexada(x.as_ref(), n)? {
                return Ok(p);
            }
        }
        let (_, mut nodo) = self.raiz_de_paginas()?;
        let mut hereda: [Obj; 4] = Default::default();
        let (mut queda, mut contenedores) = (n as i64, 0usize);
        for _ in 0..=self.num_objetos() {
            let d = nodo.dic().unwrap();
            for (h, k) in hereda.iter_mut().zip(HEREDABLES) {
                if d.tiene(k) {
                    *h = d.get(k).clone();
                }
            }
            let kids = self.get(d, "Kids")?;
            let Some(kids) = kids.lista() else { return error("nodo del árbol de páginas sin /Kids") };
            // Si hay tantas páginas como hijos, todos son páginas: no hace falta mirarlos uno a uno.
            let planos = self.get(d, "Count")?.ent() == Some(kids.len() as i64);
            let mut sig = None;
            let ini = if planos { (queda as usize).min(kids.len()) } else { 0 };
            queda -= ini as i64;
            for k in &kids[ini..] {
                if let Obj::Ref(num) = k {
                    contenedores += matches!(self.entrada(*num), crate::documento::Entrada::Dentro { .. }) as usize;
                }
                if contenedores > PACIENCIA && self.indice.get().is_none() {
                    let x = self.indice.get_or_init(|| Indice::construir(self));
                    if let Some(p) = self.pagina_indexada(x.as_ref(), n)? {
                        return Ok(p);
                    }
                }
                let o = self.resolver(k)?;
                let Some(h) = o.dic() else { continue };
                let es_nodo = h.tiene("Kids") && !self.get(h, "Type")?.es_nombre("Page");
                let cuantas = if es_nodo { self.get(h, "Count")?.ent().unwrap_or(0).max(0) } else { 1 };
                if queda < cuantas {
                    if !es_nodo {
                        return self.montar(o, hereda);
                    }
                    sig = Some(o);
                    break;
                }
                queda -= cuantas;
            }
            match sig {
                Some(s) => nodo = s,
                None => return error(format!("la página {} no existe", n as u64 + 1)),
            }
        }
        error("el árbol de páginas tiene un ciclo")
    }

    fn pagina_indexada(&self, x: Option<&Indice>, n: u32) -> Res<Option<Pagina>> {
        let (Some(x), (Obj::Ref(raiz), _)) = (x, self.raiz_de_paginas()?) else { return Ok(None) };
        let Some((num, define)) = x.bajar(raiz, n) else { return Ok(None) };
        let o = self.objeto(num)?;
        if o.dic().is_none_or(|d| d.tiene("Kids")) {
            return Ok(None); // no era una página: que lo aclare la bajada normal
        }
        let mut hereda: [Obj; 4] = Default::default();
        for i in 0..4 {
            if define[i] != 0 {
                if let Some(d) = self.objeto(define[i])?.dic() {
                    hereda[i] = d.get(HEREDABLES[i]).clone();
                }
            }
        }
        Ok(Some(self.montar(o, hereda)?))
    }

    fn montar(&self, dic: Obj, hereda: [Obj; 4]) -> Res<Pagina> {
        let d: &Dic = dic.dic().unwrap();
        let valor = |i: usize| -> Res<Obj> {
            match self.get(d, HEREDABLES[i])? {
                Obj::Nulo => self.resolver(&hereda[i]),
                o => Ok(o),
            }
        };
        let caja = |o: Obj| -> Res<Option<[f64; 4]>> {
            let Some(l) = o.lista() else { return Ok(None) };
            let mut v = [0.0; 4];
            if l.len() < 4 {
                return Ok(None);
            }
            for (x, o) in v.iter_mut().zip(l) {
                match self.resolver(o)?.num() {
                    Some(n) => *x = n,
                    None => return Ok(None),
                }
            }
            let v = [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])];
            Ok((v[0] < v[2] && v[1] < v[3]).then_some(v))
        };
        // Sin una caja válida, carta: es lo que hacen los demás lectores.
        let m = caja(valor(0)?)?.unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let c = caja(valor(1)?)?.map(|c| [c[0].max(m[0]), c[1].max(m[1]), c[2].min(m[2]), c[3].min(m[3])]);
        let c = c.filter(|c| c[0] < c[2] && c[1] < c[3]).unwrap_or(m);
        let rotar = valor(2)?.ent().unwrap_or(0).rem_euclid(360) as u32;
        let recursos = valor(3)?;
        let unidad = self.get(d, "UserUnit")?.num().filter(|&u| u > 0.0).unwrap_or(1.0);
        Ok(Pagina { mediabox: m, cropbox: c, rotar: rotar / 90 * 90, recursos, unidad, dic })
    }

    /// Los flujos de contenido de la página, en orden.
    pub fn contenidos(&self, p: &Pagina) -> Res<Vec<Obj>> {
        let c = self.get(p.dic.dic().unwrap(), "Contents")?;
        match &c {
            Obj::Nulo => Ok(Vec::new()),
            Obj::Lista(l) => l.iter().map(|o| self.resolver(o)).collect(),
            _ => Ok(vec![c]),
        }
    }
}
