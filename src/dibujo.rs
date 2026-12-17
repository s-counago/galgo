//! De una página a una imagen.
//!
//! Un contenido pequeño se interpreta de una vez y se pinta por franjas. Uno enorme no llega a estar nunca entero en
//! memoria: el hilo que descomprime un trozo lo interpreta, y el que queda libre lo pinta en una capa propia. Componer
//! capas es asociativo, así que solo hace falta orden para coser el estado gráfico y para juntar las capas, que es barato.
use crate::arbol::Pagina;
use crate::contenido::{es_vacio, punto_seguro, sub, Comun, Contexto, Estado, Interprete, Matriz, Pieza, Previo, Resultado, Tramo, CERRADO, MARGEN};
use crate::documento::{error, Documento, Error, Res};
use crate::flujo::{a_bytes, descomprimir, Config, Destino, Tabla};
use crate::hilos::{nucleos, paralelo};
use crate::objeto::{Flujo, Obj};
use crate::pintor::{preparar_todo, Acumulado, Capa, Lienzo, Pintor};
use crate::pintura::Pintura;
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};

/// Subtrazados que pinta un hilo de una vez cuando se reparte un path.
const LOTE: u32 = 2048;

pub struct Imagen {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<u8>,
}

/// Tamaño en píxeles con el lado mayor a `lado`.
pub fn encajar(w: f64, h: f64, lado: usize) -> (usize, usize) {
    let l = lado as f64;
    let (a, b) = if w >= h { (l, l * h / w + 0.5) } else { (l * w / h + 0.5, l) };
    ((a as usize).max(1), (b as usize).max(1))
}

#[derive(Clone, Copy)]
pub struct Ajustes {
    /// Bytes comprimidos a partir de los cuales un contenido se trata a trozos.
    pub enorme: u64,
    /// Bytes comprimidos de cada trozo. Pequeños, para que lo que sale quepa en la caché.
    pub zona: usize,
    /// Bytes sin comprimir a partir de los cuales una imagen se reduce sin guardarla.
    pub imagen: u64,
}
impl Default for Ajustes {
    fn default() -> Self {
        Ajustes { enorme: 1 << 20, zona: 256 * 1024, imagen: 48 << 20 }
    }
}

/// Dibuja la página con el lado mayor a `lado` píxeles.
pub fn dibujar(doc: &Documento, p: &Pagina, lado: usize) -> Res<Imagen> {
    dibujar_con(doc, p, lado, Ajustes::default())
}
pub fn dibujar_con(doc: &Documento, p: &Pagina, lado: usize, aj: Ajustes) -> Res<Imagen> {
    let c = p.cropbox;
    let (pw, ph) = if p.rotar % 180 == 0 { (c[2] - c[0], c[3] - c[1]) } else { (c[3] - c[1], c[2] - c[0]) };
    if !(pw > 0.0 && ph > 0.0 && lado > 0 && lado <= 1 << 14) {
        return error("tamaño de página inválido");
    }
    let (w, h) = encajar(pw, ph, lado);
    let s = lado as f64 / pw.max(ph);
    let ctm: Matriz = match p.rotar {
        90 => [0.0, s, s, 0.0, -c[1] * s, -c[0] * s],
        180 => [-s, 0.0, 0.0, s, c[2] * s, -c[1] * s],
        270 => [0.0, -s, -s, 0.0, c[3] * s, c[2] * s],
        _ => [s, 0.0, 0.0, -s, -c[0] * s, c[3] * s],
    };
    let o = Obra {
        cx: Contexto {
            base: ctm,
            comun: Arc::new(Comun::nuevo(aj.imagen)),
            ..Contexto::nuevo(doc, p.recursos.clone(), w, h)
        },
        costura: Mutex::new(Costura {
            pos: 0,
            espera: Vec::new(),
            cola: Vec::new(),
            estado: Estado::inicial(ctm),
            pila: Vec::new(),
            abierto: Vec::new(),
            poli: Vec::new(),
            orden: 0,
        }),
        trabajos: Mutex::default(),
        pendientes: AtomicUsize::new(0),
        acabado: Mutex::new(Acabado { orden: 0, aparcadas: BTreeMap::new(), p: Pintor::nuevo(w, 0, 0) }),
        pintores: Mutex::default(),
        bufers: Mutex::default(),
        tramos: Mutex::default(),
        roto: AtomicBool::new(false),
        error: Mutex::default(),
    };
    let mut por_capas = false;
    for f in doc.contenidos(p)? {
        let Obj::Flujo(f) = &f else { continue };
        o.costura.lock().unwrap().pos = 0;
        if o.es_enorme(f, aj.enorme)? {
            if !por_capas {
                por_capas = true;
                o.acabado.lock().unwrap().p = Pintor::nuevo(w, 0, h);
            }
            let (pos, len) = doc.situar(f)?;
            let c = Config::default();
            // En un flujo mediano, zonas más pequeñas para que cada hilo tenga varias.
            let zona = (len as usize / (c.hilos * 4)).clamp(aj.zona / 4, aj.zona);
            descomprimir(doc.fichero(), pos, len, Config { zona, ..c }, &o)?;
            o.costura.lock().unwrap().cola.push(b'\n');
        } else {
            let d = doc.datos(f)?;
            let mut k = o.costura.lock().unwrap();
            k.cola.extend_from_slice(&d);
            k.cola.push(b'\n'); // entre dos flujos siempre hay un separador
            o.exacto(&mut k)?;
        }
        if let Some(e) = o.error.lock().unwrap().take() {
            return Err(e);
        }
    }
    {
        let mut k = o.costura.lock().unwrap();
        o.exacto(&mut k)?;
    }
    let mut rgb = vec![0u8; w * h * 3];
    if por_capas {
        paralelo(nucleos(), || (), |_, _| while o.pintar() {});
        if let Some(e) = o.error.into_inner().unwrap() {
            return Err(e);
        }
        let a = o.acabado.into_inner().unwrap();
        debug_assert!(a.aparcadas.is_empty());
        por_franjas(&mut rgb, w, h, nucleos(), |_| (), |_, f0, sal| Lienzo::a_rgb(&a.p.lz.px[f0 * w..][..sal.len() / 3], sal));
    } else {
        let t = o.trabajos.into_inner().unwrap();
        // Las pinturas pequeñas se preparan a la vez; cada grande, con todos los hilos.
        let mut todas: Vec<&Pintura> = Vec::new();
        t.iter().for_each(|t| t.tramo().todas(&mut todas));
        let pequenas: Vec<&Pintura> = todas.iter().copied().filter(|p| !p.es_grande()).collect();
        let fallo = Mutex::new(None);
        paralelo(pequenas.len(), || (), |_, i| {
            if let Err(e) = pequenas[i].preparar(&o.cx) {
                fallo.lock().unwrap().get_or_insert(e);
            }
        });
        if let Some(e) = fallo.into_inner().unwrap() {
            return Err(e);
        }
        for p in todas.iter().filter(|p| p.es_grande()) {
            p.preparar(&o.cx)?;
        }
        // Con muy poco que pintar, arrancar los hilos cuesta más.
        let peso: usize = t.iter().map(|t| t.peso()).sum();
        let n = if peso < 64 && w * h < 1 << 16 { 1 } else { nucleos() * 3 };
        por_franjas(&mut rgb, w, h, n, |filas| Pintor::nuevo(w, 0, filas), |pintor, f0, sal| {
            pintor.mover(f0, f0 + sal.len() / (3 * w));
            for t in &t {
                t.en_franja(pintor);
            }
            pintor.lz.acabar(sal);
        });
    }
    Ok(Imagen { w, h, rgb })
}

/// Reparte las filas de una imagen en unas `n` franjas. Cada hilo tiene su estado, hecho para la franja más alta.
fn por_franjas<E>(rgb: &mut [u8], w: usize, h: usize, n: usize, nuevo: impl Fn(usize) -> E + Sync, f: impl Fn(&mut E, usize, &mut [u8]) + Sync) {
    let filas = h.div_ceil(n.max(1));
    let franjas: Vec<Mutex<&mut [u8]>> = rgb.chunks_mut(filas * w * 3).map(Mutex::new).collect();
    paralelo(franjas.len(), || nuevo(filas), |e, i| f(e, i * filas, &mut franjas[i].lock().unwrap()));
}

/// Un trozo del contenido, ya interpretado si se ha podido.
struct Trozo {
    pos: u64,
    b: Vec<u8>,
    /// Sin contar el margen.
    n: usize,
    seguro: Option<usize>,
    res: Option<Resultado>,
}

struct Costura {
    /// Por dónde va cosido el flujo en curso.
    pos: u64,
    espera: Vec<Trozo>,
    /// Bytes ya cosidos que no forman un operador completo.
    cola: Vec<u8>,
    estado: Estado,
    pila: Vec<Estado>,
    /// Partes de un path que aún no se sabe cómo se pinta.
    abierto: Vec<(Arc<Tramo>, Range<u32>)>,
    /// El mismo path con toda su precisión, si lleva guiones.
    poli: Vec<(bool, f64, f64)>,
    orden: u64,
}

enum Trabajo {
    Piezas { orden: u64, tramo: Arc<Tramo>, piezas: Range<usize> },
    Path(Arc<Reparto>),
}
/// Un path que viene en varios trozos: cada hilo acumula una parte y al final se revela todo junto.
struct Reparto {
    orden: u64,
    lotes: Vec<(Arc<Tramo>, Range<u32>)>,
    /// El tramo del operador que lo pinta, de donde salen el estilo y el recorte.
    tramo: Arc<Tramo>,
    pieza: Pieza,
    siguiente: AtomicUsize,
    faltan: AtomicUsize,
    suma: Mutex<Acumulado>,
}
impl Reparto {
    fn acumular(&self, i: usize, p: &mut Pintor) {
        let (t, r) = &self.lotes[i];
        p.acumular(t, r.start, r.end, self.pieza.tipo, self.tramo.estilos.get(self.pieza.estilo as usize));
    }
}
impl Trabajo {
    fn peso(&self) -> usize {
        match self {
            Trabajo::Piezas { piezas, tramo, .. } => piezas.len() + tramo.subs.len(),
            Trabajo::Path(_) => 1 << 20,
        }
    }
    fn tramo(&self) -> &Tramo {
        match self {
            Trabajo::Piezas { tramo, .. } => tramo,
            Trabajo::Path(r) => &r.tramo,
        }
    }
    fn en_franja(&self, p: &mut Pintor) {
        match self {
            Trabajo::Piezas { tramo, piezas, .. } => p.pintar(tramo, piezas.clone()),
            Trabajo::Path(r) => {
                (0..r.lotes.len()).for_each(|i| r.acumular(i, p));
                let mut a = Acumulado::default();
                p.volcar(&mut a);
                p.revelar_pieza(&mut a, &r.tramo, &r.pieza);
            }
        }
    }
}

struct Acabado {
    orden: u64,
    aparcadas: BTreeMap<u64, Listo>,
    /// Su lienzo es el de la página.
    p: Pintor,
}
enum Listo {
    Capa(Capa),
    Path(Arc<Reparto>),
    /// Se mezcla con lo que tiene debajo: no puede ir en una capa.
    Piezas(Arc<Tramo>, Range<usize>),
}

struct Obra<'a> {
    cx: Contexto<'a>,
    costura: Mutex<Costura>,
    trabajos: Mutex<VecDeque<Trabajo>>,
    /// Los que hay en `trabajos`, para mirarlo sin cerrojo.
    pendientes: AtomicUsize,
    acabado: Mutex<Acabado>,
    pintores: Mutex<Vec<Pintor>>,
    bufers: Mutex<Vec<Vec<u8>>>,
    /// Listas de dibujo ya pintadas, para no estar siempre pidiendo y soltando memoria.
    tramos: Mutex<Vec<Tramo>>,
    roto: AtomicBool,
    error: Mutex<Option<Error>>,
}

impl Destino for Obra<'_> {
    fn recibir(&self, pos: u64, datos: &[u16], tabla: &Tabla) {
        if self.roto.load(Relaxed) {
            return;
        }
        let mut b = self.bufers.lock().unwrap().pop().unwrap_or_default();
        let n = datos.len();
        if b.len() < n + MARGEN {
            b.resize(n + MARGEN, 0);
        }
        a_bytes(datos, tabla, &mut b[..n]);
        b[n..n + MARGEN].fill(b' ');
        let seguro = punto_seguro(&b, n);
        let res = seguro.and_then(|s| {
            let e = self.costura.lock().unwrap().estado.clone();
            Interprete::especular(&self.cx, e, self.tramo_libre(), &b[s..], n - s)
        });
        let r = self.coser(Trozo { pos, b, n, seguro, res });
        if let Err(e) = r {
            self.error.lock().unwrap().get_or_insert(e);
            self.roto.store(true, Relaxed);
        }
    }
    fn pendiente(&self) -> bool {
        self.pendientes.load(Acquire) > 0
    }
    fn trabajar(&self) {
        self.pintar();
    }
}

impl Obra<'_> {
    fn es_enorme(&self, f: &Flujo, enorme: u64) -> Res<bool> {
        Ok(self.cx.doc.es_flate_simple(f)? && self.cx.doc.situar(f)?.1 >= enorme)
    }

    fn tramo_libre(&self) -> Tramo {
        self.tramos.lock().unwrap().pop().unwrap_or_default()
    }
    fn reciclar(&self, t: Arc<Tramo>) {
        if let Ok(mut t) = Arc::try_unwrap(t) {
            t.vaciar();
            self.tramos.lock().unwrap().push(t);
        }
    }

    // ------------------------------------------------------------------------------------ costura

    fn coser(&self, t: Trozo) -> Res<()> {
        let mut k = self.costura.lock().unwrap();
        k.espera.push(t);
        while let Some(i) = k.espera.iter().position(|t| t.pos == k.pos) {
            let t = k.espera.swap_remove(i);
            k.pos += t.n as u64;
            let b = self.enganchar(&mut k, t)?;
            self.bufers.lock().unwrap().push(b);
        }
        Ok(())
    }
    fn enganchar(&self, k: &mut Costura, t: Trozo) -> Res<Vec<u8>> {
        let datos = &t.b[..t.n];
        let Some(s) = t.seguro else {
            k.cola.extend_from_slice(datos);
            self.exacto(k)?;
            return Ok(t.b);
        };
        // Lo que quedaba a medias se completa con el principio de este trozo.
        // El corte está entre dos elementos, salvo que la conjetura fuera mala: por eso se puede añadir un separador.
        k.cola.extend_from_slice(&datos[..s]);
        k.cola.push(b'\n');
        self.exacto(k)?;
        let bueno = es_vacio(&k.cola);
        if let (true, Some(mut r)) = (bueno, t.res) {
            let seguir = !k.abierto.is_empty();
            let entero = seguir && (r.quiere_previo || r.primero.as_ref().is_some_and(|p| p.indivisible));
            if !entero && r.asentar(&k.estado) {
                k.cola.clear();
                k.cola.extend_from_slice(&datos[s + r.hasta..]);
                let mut pila = std::mem::take(&mut r.pila);
                k.pila.append(&mut pila);
                self.anotar(k, r);
                return Ok(t.b);
            }
        }
        k.cola.pop();
        k.cola.extend_from_slice(&datos[s..]);
        self.exacto(k)?;
        Ok(t.b)
    }
    /// Interpreta la cola desde el estado real, y deja en ella lo que no llega a ser un operador.
    fn exacto(&self, k: &mut Costura) -> Res<()> {
        let mut b = std::mem::take(&mut k.cola);
        if es_vacio(&b) {
            return Ok(());
        }
        let n = b.len();
        b.resize(n + MARGEN, b' ');
        // El último subtrazado puede seguir: se lleva consigo.
        let mut previo = Previo::default();
        let ultimo = k.abierto.last().cloned();
        if let Some((t, r)) = k.abierto.last_mut() {
            anadir(&mut previo, t, r.end - 1..r.end);
            r.end -= 1;
            if r.start == r.end {
                k.abierto.pop();
            }
        }
        let (estado, pila) = (k.estado.clone(), k.pila.clone());
        let mut r = Interprete::exacto(&self.cx, estado.clone(), std::mem::take(&mut k.pila), previo, &b, n)?;
        if !(k.abierto.is_empty() && k.poli.is_empty()) && r.primero.as_ref().is_some_and(|p| p.indivisible) {
            // No se puede pintar por partes: se repite con el path entero.
            let mut previo = Previo { poli: std::mem::take(&mut k.poli), ..Previo::default() };
            for (t, r) in k.abierto.drain(..) {
                anadir(&mut previo, &t, r);
            }
            if let Some((t, r)) = ultimo {
                anadir(&mut previo, &t, r.end - 1..r.end);
            }
            r = Interprete::exacto(&self.cx, estado, pila, previo, &b, n)?;
        }
        k.pila = std::mem::take(&mut r.pila);
        b.truncate(n);
        b.drain(..r.hasta);
        k.cola = b;
        self.anotar(k, r);
        Ok(())
    }
    /// Pone en la cola de trabajo lo que ya se puede pintar.
    fn anotar(&self, k: &mut Costura, r: Resultado) {
        k.estado = r.fin;
        if r.primero.is_some() {
            k.poli.clear();
        }
        k.poli.extend(r.poli);
        let t = Arc::new(r.tramo);
        let (n, total) = (t.subs.len() as u32, t.piezas.len());
        match r.primero.filter(|_| !k.abierto.is_empty()) {
            None => self.encargar(k, &t, 0..total),
            Some(p) => {
                // Este operador acaba el path que venía de antes.
                self.encargar(k, &t, 0..p.piezas.start);
                if !p.subs.is_empty() {
                    k.abierto.push((t.clone(), p.subs));
                }
                let partes = std::mem::take(&mut k.abierto);
                if !p.piezas.is_empty() {
                    let lotes: Vec<_> = partes
                        .iter()
                        .flat_map(|(t, r)| r.clone().step_by(LOTE as usize).map(move |a| (t.clone(), a..(a + LOTE).min(r.end))))
                        .collect();
                    let r = Reparto {
                        orden: k.orden,
                        faltan: AtomicUsize::new(lotes.len()),
                        lotes,
                        pieza: t.piezas[p.piezas.start],
                        tramo: t.clone(),
                        siguiente: AtomicUsize::new(0),
                        suma: Mutex::default(),
                    };
                    k.orden += 1;
                    self.encolar(Trabajo::Path(Arc::new(r)));
                }
                self.encargar(k, &t, p.piezas.end..total);
            }
        }
        if r.abierto < n {
            k.abierto.push((t, r.abierto..n));
        }
    }
    fn encargar(&self, k: &mut Costura, tramo: &Arc<Tramo>, piezas: Range<usize>) {
        if !piezas.is_empty() {
            self.encolar(Trabajo::Piezas { orden: k.orden, tramo: tramo.clone(), piezas });
            k.orden += 1;
        }
    }

    // ------------------------------------------------------------------------------------ pintura

    fn encolar(&self, t: Trabajo) {
        let mut q = self.trabajos.lock().unwrap();
        q.push_back(t);
        self.pendientes.store(q.len(), Release);
    }
    /// Hace un trabajo de la cola, o lo que quede de un path repartido. Falso si no hay ninguno.
    fn pintar(&self) -> bool {
        let t = {
            let mut q = self.trabajos.lock().unwrap();
            let t = match q.front() {
                None => return false,
                Some(Trabajo::Path(r)) => Trabajo::Path(r.clone()), // se queda hasta que se acaben los lotes
                Some(_) => q.pop_front().unwrap(),
            };
            self.pendientes.store(q.len(), Release);
            t
        };
        if let Err(e) = preparar_todo(t.tramo(), &self.cx) {
            // Se sigue sin ello: la página ya va a dar error.
            self.error.lock().unwrap().get_or_insert(e);
            self.roto.store(true, Relaxed);
        }
        if let Trabajo::Piezas { orden, tramo, piezas } = &t {
            if tramo.mezcla() {
                let mut a = self.acabado.lock().unwrap();
                a.aparcadas.insert(*orden, Listo::Piezas(tramo.clone(), piezas.clone()));
                a.avanzar();
                return true;
            }
        }
        let mut p = self.pintores.lock().unwrap().pop().unwrap_or_else(|| Pintor::nuevo(self.cx.w, 0, self.cx.h));
        match t {
            Trabajo::Piezas { orden, tramo, piezas } => {
                p.pintar(&tramo, piezas);
                self.entregar_capa(orden, &mut p.lz);
                self.reciclar(tramo);
            }
            Trabajo::Path(r) => self.repartir(&r, &mut p),
        }
        self.pintores.lock().unwrap().push(p);
        true
    }
    fn repartir(&self, r: &Arc<Reparto>, p: &mut Pintor) {
        let mut hechos = 0;
        loop {
            let i = r.siguiente.fetch_add(1, Relaxed);
            if i >= r.lotes.len() {
                break;
            }
            r.acumular(i, p);
            hechos += 1;
        }
        {
            let mut q = self.trabajos.lock().unwrap();
            if matches!(q.front(), Some(Trabajo::Path(x)) if Arc::ptr_eq(x, r)) {
                q.pop_front();
                self.pendientes.store(q.len(), Release);
            }
        }
        if hechos > 0 {
            p.volcar(&mut r.suma.lock().unwrap());
            if r.faltan.fetch_sub(hechos, AcqRel) == hechos {
                let mut a = self.acabado.lock().unwrap();
                a.aparcadas.insert(r.orden, Listo::Path(r.clone()));
                a.avanzar();
            }
        }
    }
    fn entregar_capa(&self, orden: u64, lz: &mut Lienzo) {
        {
            let mut a = self.acabado.lock().unwrap();
            if a.orden == orden {
                a.p.lz.absorber(lz);
                a.orden += 1;
                a.avanzar();
                return;
            }
        }
        let c = lz.extraer();
        let mut a = self.acabado.lock().unwrap();
        a.aparcadas.insert(orden, Listo::Capa(c));
        a.avanzar();
    }
}

impl Acabado {
    fn avanzar(&mut self) {
        while let Some(l) = self.aparcadas.remove(&self.orden) {
            self.orden += 1;
            match l {
                Listo::Capa(c) => self.p.lz.componer(&c),
                Listo::Path(r) => {
                    self.p.revelar_pieza(&mut std::mem::take(&mut r.suma.lock().unwrap()), &r.tramo, &r.pieza);
                }
                Listo::Piezas(t, r) => self.p.pintar(&t, r),
            }
        }
    }
}

fn anadir(p: &mut Previo, t: &Tramo, r: Range<u32>) {
    for i in r {
        let (pts, _) = sub(&t.pts, &t.subs, i);
        p.subs.push(p.pts.len() as u32 | t.subs[i as usize] & CERRADO);
        p.pts.extend_from_slice(pts);
    }
}
