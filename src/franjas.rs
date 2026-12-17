//! Pintar un contenido enorme mientras va llegando.
//!
//! La página se parte en franjas, cada una con su trozo del único lienzo. El hilo que se queda libre coge una franja y
//! pinta en ella, en orden, todo lo que haya llegado. Así no hacen falta capas, lo que se mezcla con lo de debajo no es
//! un caso aparte, y cada hilo trabaja en un trozo de lienzo que le cabe en la caché.
//!
//! Antes de pintar una lista se mira qué piezas tocan cada franja. Un path que viene en varias listas es distinto: cada
//! hilo acumula una parte a tamaño de página, y las franjas solo lo revelan.
use crate::contenido::{sub, Contexto, Pieza, Tipo, Tramo};
use crate::documento::Res;
use crate::hilos::{nucleos, paralelo};
use crate::pintor::{preparar_todo, Acumulado, Lienzo, Pintor};
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};

/// Subtrazados que acumula un hilo de una vez cuando se reparte un path.
const LOTE: u32 = 2048;
/// Trabajos que se esperan antes de ponerse con una franja, mientras se pueda hacer otra cosa.
const TANDA: usize = 4;

/// Qué piezas tocan cada franja.
struct Indice {
    /// Dónde empieza cada franja en `piezas`, y al final el total.
    desde: Vec<u32>,
    piezas: Vec<u32>,
}
impl Indice {
    fn nuevo(t: &Tramo, piezas: Range<usize>, alto: usize, n: usize) -> Indice {
        let mut v: Vec<(u32, u16, u16)> = Vec::with_capacity(piezas.len());
        let mut desde = vec![0u32; n + 1];
        let mut i = piezas.start;
        while i < piezas.end {
            let (y0, y1) = filas(t, i);
            // Una fila de más por cada lado, por el redondeo.
            let (a, b) = ((y0 - 1.0).max(0.0) as usize / alto, ((y1 + 2.0).max(0.0) as usize).div_ceil(alto).min(n));
            if a < b {
                v.push((i as u32, a as u16, b as u16));
                desde[a..b].iter_mut().for_each(|c| *c += 1);
            }
            i = siguiente(t, i);
        }
        let mut s = 0;
        for c in &mut desde {
            s += std::mem::replace(c, s);
        }
        let mut sal = vec![0; s as usize];
        let mut en = desde.clone();
        for (i, a, b) in v {
            for c in &mut en[a as usize..b as usize] {
                sal[*c as usize] = i;
                *c += 1;
            }
        }
        Indice { desde, piezas: sal }
    }
    fn de(&self, franja: usize) -> &[u32] {
        &self.piezas[self.desde[franja] as usize..self.desde[franja + 1] as usize]
    }
}
/// La pieza que va detrás de `i`, saltándose lo que lleve dentro.
fn siguiente(t: &Tramo, i: usize) -> usize {
    let p = &t.piezas[i];
    if p.tipo == Tipo::Grupo { p.b as usize } else { i + 1 }
}
/// Entre qué filas está una pieza, por exceso.
fn filas(t: &Tramo, i: usize) -> (f32, f32) {
    let p = &t.piezas[i];
    let mut r = (f32::MAX, f32::MIN);
    let mut con = |a: f32, b: f32| r = (r.0.min(a), r.1.max(b));
    match p.tipo {
        Tipo::Nada => {}
        Tipo::Grupo => {
            let mut j = i + 1;
            while j < p.b as usize {
                let (a, b) = filas(t, j);
                con(a, b);
                j = siguiente(t, j);
            }
        }
        Tipo::Cajas => t.cajas[p.a as usize..p.b as usize].iter().for_each(|c| con(c.y0, c.y1)),
        Tipo::Relleno | Tipo::RellenoPar | Tipo::Trazo => {
            if p.a < p.b {
                let en = |i: u32| t.subs.get(i as usize).map_or(t.pts.len(), |s| (s & !crate::contenido::CERRADO) as usize);
                t.pts[en(p.a)..en(p.b)].iter().for_each(|q| con(q[1], q[1]));
            }
            if p.tipo == Tipo::Trazo {
                let e = &t.estilos[p.estilo as usize];
                t.segmentos[e.a as usize..e.b as usize].iter().flatten().for_each(|q| con(q[1] as f32, q[1] as f32));
                let a = e.alcance() as f32;
                r = (r.0 - a, r.1 + a);
            }
        }
    }
    if let Some(i) = p.recorte.checked_sub(1) {
        let c = t.recortes[i as usize].caja;
        r = (r.0.max(c[1] as f32), r.1.min(c[3] as f32));
    }
    r
}

/// Algo que pintar de una lista de dibujo.
pub struct Trabajo {
    tramo: Arc<Tramo>,
    que: Que,
    /// Si las franjas ya lo pueden pintar.
    listo: AtomicBool,
}
enum Que {
    Piezas(Range<usize>, OnceLock<Indice>),
    Path(Reparto),
}
/// Un path que viene en varias listas: cada hilo acumula unos lotes.
struct Reparto {
    lotes: Vec<(Arc<Tramo>, Range<u32>)>,
    /// Está en la lista del operador que lo pinta, de donde salen el estilo y el recorte.
    pieza: Pieza,
    siguiente: AtomicUsize,
    faltan: AtomicUsize,
    suma: RwLock<Acumulado>,
    /// Cuántos hilos como mucho: cada uno necesita un plano del tamaño de la página.
    hilos: usize,
}
/// Si los subtrazados miden de media pocos píxeles. Se mira uno de cada lote.
fn menudos(lotes: &[(Arc<Tramo>, Range<u32>)]) -> bool {
    let mut largo = 0.0;
    for (t, r) in lotes {
        let (p, _) = sub(&t.pts, &t.subs, r.start);
        let [x, y] = [0, 1].map(|k| p.iter().fold((f32::MAX, f32::MIN), |m, p| (m.0.min(p[k]), m.1.max(p[k]))));
        largo += (x.1 - x.0).max(y.1 - y.0);
    }
    largo < 16.0 * lotes.len() as f32
}
impl Trabajo {
    pub fn piezas(tramo: Arc<Tramo>, piezas: Range<usize>) -> Trabajo {
        Trabajo { tramo, que: Que::Piezas(piezas, OnceLock::new()), listo: AtomicBool::new(false) }
    }
    /// El path de `pieza`, que está en `tramo`, con los subtrazados de `partes`.
    pub fn path(tramo: Arc<Tramo>, pieza: Pieza, partes: Vec<(Arc<Tramo>, Range<u32>)>) -> Trabajo {
        let lotes: Vec<_> = partes
            .iter()
            .flat_map(|(t, r)| r.clone().step_by(LOTE as usize).map(move |a| (t.clone(), a..(a + LOTE).min(r.end))))
            .collect();
        let faltan = AtomicUsize::new(lotes.len());
        // Las figuras pequeñas se acumulan más deprisa de lo que se descomprimen: con la mitad sobra.
        let hilos = if menudos(&lotes) { nucleos().div_ceil(2) } else { nucleos() };
        let r = Reparto { lotes, pieza, siguiente: AtomicUsize::new(0), faltan, suma: RwLock::default(), hilos };
        Trabajo { tramo, que: Que::Path(r), listo: AtomicBool::new(false) }
    }
    pub fn peso(&self) -> usize {
        match &self.que {
            Que::Piezas(p, _) => p.len() + self.tramo.subs.len(),
            Que::Path(_) => 1 << 20,
        }
    }
    pub fn tramo(&self) -> &Tramo {
        &self.tramo
    }
    fn acumular(&self, r: &Reparto, i: usize, p: &mut Pintor) {
        let (t, subs) = &r.lotes[i];
        p.acumular(t, subs.start, subs.end, r.pieza.tipo, self.tramo.estilos.get(r.pieza.estilo as usize));
    }
    /// Lo pinta en una franja sin haberlo preparado.
    pub fn en_franja(&self, p: &mut Pintor) {
        match &self.que {
            Que::Piezas(piezas, _) => p.pintar(&self.tramo, piezas.clone()),
            Que::Path(r) => {
                (0..r.lotes.len()).for_each(|i| self.acumular(r, i, p));
                let mut a = Acumulado::default();
                p.volcar(&mut a);
                p.revelar_pieza(&mut a, &self.tramo, &r.pieza);
            }
        }
    }
}

struct Cola {
    /// Lo que no han acabado de pintar todas las franjas. El primero es el número `base`.
    trabajos: VecDeque<Arc<Trabajo>>,
    base: usize,
    /// Todos los de antes de este número están preparados.
    listos: usize,
    /// Trabajos que tiene que haber para que merezca la pena ponerse con una franja.
    tanda: usize,
    /// Lo que hay que preparar antes de pintarlo.
    crudos: VecDeque<Arc<Trabajo>>,
    /// Hilos que están acumulando el path que va el primero en `crudos`.
    sumando: usize,
    turnos: Vec<Turno>,
    /// Alguien ha entrado en pánico: lo que queda no se va a acabar.
    roto: bool,
}
#[derive(Clone, Default)]
struct Turno {
    /// Número del siguiente trabajo que le toca.
    siguiente: usize,
    ocupada: bool,
}
impl Cola {
    /// Si el primero de los crudos se puede coger.
    fn hay_crudo(&self) -> bool {
        self.crudos.front().is_some_and(|t| match &t.que {
            Que::Piezas(..) => true,
            Que::Path(r) => self.sumando < r.hilos,
        })
    }
    /// Las franjas que se pueden coger.
    fn libres(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.turnos.len()).filter(|&i| !self.turnos[i].ocupada && self.turnos[i].siguiente + self.tanda <= self.listos)
    }
}

enum Faena {
    Preparar(Arc<Trabajo>),
    Pintar(usize, Vec<Arc<Trabajo>>),
}

pub struct Franjas {
    w: usize,
    h: usize,
    /// Filas de cada franja, menos quizá la última.
    alto: usize,
    cola: Mutex<Cola>,
    aviso: Condvar,
    /// Cuántas faenas se pueden coger, para mirarlo sin cerrojo.
    hay: AtomicUsize,
    /// Cuántos trabajos están sin acabar.
    sin_acabar: AtomicUsize,
    /// Se crean al usarlos: casi todas las páginas se pintan de otra manera.
    lienzos: Vec<Mutex<Option<Lienzo>>>,
    /// Los de una franja, y los del tamaño de la página, que solo acumulan.
    pintores: Mutex<Vec<Pintor>>,
    acumuladores: Mutex<Vec<Pintor>>,
    /// Listas de dibujo ya pintadas, para no estar siempre pidiendo y soltando memoria.
    tramos: Mutex<Vec<Tramo>>,
}

impl Franjas {
    pub fn nuevas(w: usize, h: usize, n: usize) -> Franjas {
        let alto = h.div_ceil(n.max(1));
        let n = h.div_ceil(alto);
        let cola = Cola { trabajos: VecDeque::new(), base: 0, listos: 0, tanda: TANDA, crudos: VecDeque::new(), sumando: 0, turnos: vec![Turno::default(); n], roto: false };
        Franjas {
            w,
            h,
            alto,
            cola: Mutex::new(cola),
            aviso: Condvar::new(),
            hay: AtomicUsize::new(0),
            sin_acabar: AtomicUsize::new(0),
            lienzos: (0..n).map(|_| Mutex::default()).collect(),
            pintores: Mutex::default(),
            acumuladores: Mutex::default(),
            tramos: Mutex::default(),
        }
    }

    pub fn tramo_libre(&self) -> Tramo {
        self.tramos.lock().unwrap().pop().unwrap_or_default()
    }
    /// Pone un trabajo detrás de los que haya.
    pub fn encolar(&self, t: Trabajo) {
        let t = Arc::new(t);
        let mut c = self.cola.lock().unwrap();
        c.trabajos.push_back(t.clone());
        c.crudos.push_back(t);
        self.contar(&c);
    }
    pub fn pendiente(&self) -> bool {
        self.hay.load(Acquire) > 0
    }
    /// Si hay tanto por pintar que es mejor no traer más.
    pub fn lleno(&self) -> bool {
        self.sin_acabar.load(Acquire) >= nucleos() * 6 + TANDA
    }
    fn contar(&self, c: &Cola) {
        self.hay.store(c.hay_crudo() as usize + c.libres().count(), Release);
        self.sin_acabar.store(c.trabajos.len(), Release);
        self.aviso.notify_all();
    }

    fn coger(&self, c: &mut Cola) -> Option<Faena> {
        let f = if c.hay_crudo() {
            let t = c.crudos[0].clone();
            // Un path se queda hasta que se acaben los lotes: lo hacen entre varios.
            if matches!(t.que, Que::Piezas(..)) {
                c.crudos.pop_front();
            } else {
                c.sumando += 1;
            }
            Faena::Preparar(t)
        } else {
            // La que vaya más atrasada.
            let i = c.libres().min_by_key(|&i| c.turnos[i].siguiente)?;
            c.turnos[i].ocupada = true;
            Faena::Pintar(i, c.trabajos.range(c.turnos[i].siguiente - c.base..c.listos - c.base).cloned().collect())
        };
        self.contar(c);
        Some(f)
    }
    /// Hace una parte de lo pendiente. Falso si ahora no hay nada que se pueda hacer.
    pub fn trabajar(&self, cx: &Contexto) -> Res<bool> {
        let f = self.coger(&mut self.cola.lock().unwrap());
        let _guardia = Guardia(self);
        match f {
            None => return Ok(false),
            Some(Faena::Preparar(t)) => self.preparar(&t, cx)?,
            Some(Faena::Pintar(i, ts)) => {
                let mut p = self.pintores.lock().unwrap().pop().unwrap_or_else(|| Pintor::sin_lienzo(self.w, self.alto));
                {
                    let mut l = self.lienzos[i].lock().unwrap();
                    let l = l.get_or_insert_with(|| Lienzo::nuevo(self.w, i * self.alto, ((i + 1) * self.alto).min(self.h)));
                    p.sobre(l, |p| ts.iter().for_each(|t| self.pintar(t, i, p)));
                }
                self.pintores.lock().unwrap().push(p);
                let n = ts.len();
                drop(ts);
                self.pasar(i, n);
            }
        }
        Ok(true)
    }
    /// Trabaja hasta que no quede nada, con todos los hilos.
    pub fn vaciar(&self, cx: &Contexto) -> Res<()> {
        {
            let mut c = self.cola.lock().unwrap();
            c.tanda = 1;
            self.contar(&c);
        }
        let error = Mutex::new(None);
        paralelo(nucleos(), || (), |_, _| loop {
            match self.trabajar(cx) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    error.lock().unwrap().get_or_insert(e);
                    continue;
                }
            }
            let mut c = self.cola.lock().unwrap();
            while !c.trabajos.is_empty() && !self.pendiente() && !c.roto {
                c = self.aviso.wait(c).unwrap();
            }
            if c.trabajos.is_empty() || c.roto {
                return;
            }
        });
        error.into_inner().unwrap().map_or(Ok(()), Err)
    }
    /// La página, en bytes RGB.
    pub fn acabar(&self, rgb: &mut [u8]) {
        let f: Vec<_> = rgb.chunks_mut(self.alto * self.w * 3).map(Mutex::new).collect();
        paralelo(f.len(), || (), |_, i| {
            let mut sal = f[i].lock().unwrap();
            match &mut *self.lienzos[i].lock().unwrap() {
                Some(l) => l.acabar(&mut sal),
                None => sal.fill(255),
            }
        });
    }
    /// Los trabajos, si no se van a pintar aquí.
    pub fn sacar(self) -> VecDeque<Arc<Trabajo>> {
        self.cola.into_inner().unwrap().trabajos
    }

    fn pintar(&self, t: &Trabajo, franja: usize, p: &mut Pintor) {
        match &t.que {
            Que::Piezas(_, indice) => p.pintar_estas(&t.tramo, indice.get().expect("está listo").de(franja)),
            Que::Path(r) => p.revelar_de(&r.suma.read().unwrap(), &t.tramo, &r.pieza),
        }
    }
    /// La franja `i` ha pintado `n` trabajos.
    fn pasar(&self, i: usize, n: usize) {
        let mut acabados = Vec::new();
        {
            let mut c = self.cola.lock().unwrap();
            c.turnos[i].siguiente += n;
            c.turnos[i].ocupada = false;
            let min = c.turnos.iter().map(|t| t.siguiente).min().unwrap();
            while c.base < min {
                acabados.extend(c.trabajos.pop_front());
                c.base += 1;
            }
            self.contar(&c);
        }
        for t in acabados {
            let Ok(Trabajo { tramo, que, .. }) = Arc::try_unwrap(t) else { continue };
            let mut v = vec![tramo];
            if let Que::Path(r) = que {
                v.extend(r.lotes.into_iter().map(|l| l.0));
            }
            for t in v {
                if let Ok(mut t) = Arc::try_unwrap(t) {
                    let mut libres = self.tramos.lock().unwrap();
                    // Un path larguísimo deja muchas más de las que hacen falta después.
                    if libres.len() < nucleos() * 2 {
                        t.vaciar();
                        libres.push(t);
                    }
                }
            }
        }
    }

    fn preparar(&self, t: &Arc<Trabajo>, cx: &Contexto) -> Res<()> {
        let r = match &t.que {
            Que::Piezas(piezas, indice) => {
                let _ = indice.set(Indice::nuevo(&t.tramo, piezas.clone(), self.alto, self.lienzos.len()));
                preparar_todo(&t.tramo, cx)
            }
            Que::Path(r) => {
                if !self.acumular(t, r) {
                    return Ok(());
                }
                preparar_todo(&t.tramo, cx)
            }
        };
        // Aunque falle se sigue: la página ya va a dar error.
        t.listo.store(true, Release);
        let mut c = self.cola.lock().unwrap();
        while c.trabajos.get(c.listos - c.base).is_some_and(|t| t.listo.load(Acquire)) {
            c.listos += 1;
        }
        self.contar(&c);
        r
    }
    /// Acumula lotes de un path hasta que no queden. Verdadero si con los de este hilo se ha completado.
    fn acumular(&self, t: &Arc<Trabajo>, r: &Reparto) -> bool {
        let mut p = self.acumuladores.lock().unwrap().pop().unwrap_or_else(|| Pintor::sin_lienzo(self.w, self.h));
        let mut hechos = 0;
        loop {
            let i = r.siguiente.fetch_add(1, Relaxed);
            if i >= r.lotes.len() {
                break;
            }
            t.acumular(r, i, &mut p);
            hechos += 1;
        }
        {
            let mut c = self.cola.lock().unwrap();
            if c.crudos.front().is_some_and(|x| Arc::ptr_eq(x, t)) {
                c.crudos.pop_front();
                c.sumando = 0;
                self.contar(&c);
            }
        }
        if hechos > 0 {
            p.volcar(&mut r.suma.write().unwrap());
        }
        self.acumuladores.lock().unwrap().push(p);
        hechos > 0 && r.faltan.fetch_sub(hechos, AcqRel) == hechos
    }
}

/// Si el hilo entra en pánico con algo a medias, los que esperan tienen que saberlo.
struct Guardia<'a>(&'a Franjas);
impl Drop for Guardia<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut c: MutexGuard<Cola> = self.0.cola.lock().unwrap_or_else(|e| e.into_inner());
            c.roto = true;
            self.0.aviso.notify_all();
        }
    }
}
