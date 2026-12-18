//! Un único flujo Deflate descomprimido por todos los núcleos a la vez, sin tenerlo nunca entero en memoria.
//!
//! La entrada se parte en zonas. Cada hilo coge las dos siguientes, busca a ciegas el primer bloque que empieza en
//! cada una y las decodifica a la vez, con los símbolos de las dos entrelazados, hasta la primera frontera de bloque
//! de la zona posterior, con marcadores donde haría falta la ventana que aún no se conoce. Coser una zona con la anterior es barato (resolver sus últimos 32 KiB), así
//! que se hace en orden y bajo el cerrojo; entregar los datos, que es caro, vuelve a ir en paralelo.
//!
//! No hay lotes ni barreras: un hilo lento retrasa la entrega de su zona, pero los demás siguen decodificando
//! mientras queden búferes. Si una zona no empieza donde acabó la anterior (falso positivo, bloques fijos o
//! almacenados), se repite desde el punto bueno.
use crate::inflar::{buscar_bloque, cabecera_zlib, decodificar_bloques, decodificar_dos, Carril, Inflador, Parada, COLA, RELLENO, RESERVA, VENTANA};
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::sync::{Condvar, Mutex};

/// Convierte un símbolo en su byte: 0..256 es él mismo y 0x8000.. apunta a la ventana.
pub type Tabla = [u8; 65536];

/// Escribe en `sal` los bytes de `datos`. La mayoría de los bloques no apunta a la ventana, y se copian de golpe.
pub fn a_bytes(datos: &[u16], tabla: &Tabla, sal: &mut [u8]) {
    const N: usize = 32;
    let n = datos.len();
    let sal = &mut sal[..n];
    let mut i = 0;
    while i + N <= n {
        let (d, s): (&[u16; N], &mut [u8; N]) = (datos[i..i + N].try_into().unwrap(), (&mut sal[i..i + N]).try_into().unwrap());
        if d.iter().fold(0, |a, b| a | b) & 0x8000 == 0 {
            for k in 0..N {
                s[k] = d[k] as u8;
            }
        } else {
            for k in 0..N {
                s[k] = tabla[d[k] as usize];
            }
        }
        i += N;
    }
    for k in i..n {
        sal[k] = tabla[datos[k] as usize];
    }
}

/// Recibe trozos del flujo decodificado, desde varios hilos y en cualquier orden.
pub trait Destino: Sync {
    /// `datos` son símbolos: el byte de cada uno es `tabla[símbolo]`. `pos` es la posición del primero.
    fn recibir(&self, pos: u64, datos: &[u16], tabla: &Tabla);
    /// Trabajo que han dejado pendiente las entregas. Los hilos lo atienden antes de seguir descomprimiendo.
    fn pendiente(&self) -> bool {
        false
    }
    /// Si hay tanto a medias que no conviene descomprimir más por ahora. Tiene que haber algo en marcha que lo alivie.
    fn lleno(&self) -> bool {
        false
    }
    /// Hace una parte de lo pendiente, si queda algo.
    fn trabajar(&self) {}
}

#[derive(Clone, Copy)]
pub struct Config {
    pub hilos: usize,
    /// Bytes comprimidos por zona.
    pub zona: usize,
    /// Zonas decodificadas en espera, como máximo, además de dos por hilo.
    pub espera: usize,
}
impl Default for Config {
    fn default() -> Self {
        Config { hilos: crate::hilos::nucleos(), zona: 512 * 1024, espera: 1 }
    }
}

/// Para un flujo de `len` bytes comprimidos. Cada zona cuesta buscar su primer bloque y coserla con la anterior, así
/// que mejor grandes; pero no tanto que un hilo se quede con pocas.
pub fn zonas(len: u64) -> Config {
    let c = Config::default();
    Config { zona: (len as usize / (c.hilos * 8)).clamp(256 * 1024, 1024 * 1024), ..c }
}

/// Lee sin mover el cursor: varios hilos comparten el fichero. No se usa mmap porque sus páginas cuentan como RAM.
pub fn leer_en(f: &File, buf: &mut [u8], pos: u64) -> io::Result<usize> {
    let mut hecho = 0;
    while hecho < buf.len() {
        #[cfg(unix)]
        let k = std::os::unix::fs::FileExt::read_at(f, &mut buf[hecho..], pos + hecho as u64)?;
        #[cfg(windows)]
        let k = std::os::windows::fs::FileExt::seek_read(f, &mut buf[hecho..], pos + hecho as u64)?;
        if k == 0 {
            break;
        }
        hecho += k;
    }
    Ok(hecho)
}

struct Trozo {
    i: u64,
    /// `VENTANA` marcadores y, detrás, la salida.
    sal: Vec<u16>,
    n: usize,
    /// Bit absoluto donde empezó y donde se detuvo. `None` si no encontró ningún bloque.
    ini: Option<u64>,
    fin: u64,
    parada: Parada,
}

struct Trabajador {
    ent: Vec<u8>,
    z: Box<Inflador>,
    tabla: Box<Tabla>,
}

struct Cosido {
    trozo: Trozo,
    ventana: Box<[u8; VENTANA]>,
    pos: u64,
}

struct Estado {
    proxima: u64,
    por_coser: u64,
    listos: Vec<Trozo>,
    entregas: VecDeque<Cosido>,
    libres: Vec<Vec<u16>>,
    ventanas: Vec<Box<[u8; VENTANA]>>,
    ventana: Box<[u8; VENTANA]>,
    bit: u64,
    pos: u64,
    acabado: bool,
    /// Entregas y trabajos en marcha, que pueden dejar más trabajo.
    en_curso: usize,
    error: Option<io::Error>,
    repetidas: u64,
}

pub struct Resumen {
    pub bytes: u64,
    pub zonas: u64,
    /// Zonas que hubo que repetir en serie.
    pub repetidas: u64,
}

struct Flujo<'a> {
    f: &'a File,
    pos: u64,
    len: u64,
    zona: u64,
    zonas: u64,
}

fn corrupto() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "flujo Deflate corrupto")
}

/// Una zona a medias: hasta dónde se ha cargado su entrada y dónde tiene que parar.
struct Curso {
    /// El byte del flujo que está en `ent[0]`.
    e0: u64,
    cargado: usize,
    /// El bit, relativo a `ent`, en o tras el cual el primer bloque que empiece ya es de la zona siguiente.
    meta: u64,
}

/// Lo que se carga de más detrás de una zona, para que el último bloque no tenga que esperar.
const MARGEN: u64 = 64 * 1024;

impl Flujo<'_> {
    /// Decodifica la zona `i` desde el bit `desde` o, si no se sabe, desde el primer bloque que encuentre.
    fn decodificar(&self, t: &mut Trozo, w: &mut Trabajador, desde: Option<u64>) -> io::Result<()> {
        if let Some(mut c) = self.empezar(t, w, desde)? {
            self.seguir(t, w, &mut c, false)?;
        }
        Ok(())
    }

    /// Dos zonas a la vez en el mismo hilo, con sus símbolos entrelazados (véase `decodificar_dos`).
    fn decodificar_par(&self, a: (&mut Trozo, &mut Trabajador), b: (&mut Trozo, &mut Trabajador)) -> io::Result<()> {
        let ((ta, wa), (tb, wb)) = (a, b);
        let desde = if ta.i == 0 { Some(16) } else { None };
        let (ca, cb) = (self.empezar(ta, wa, desde)?, self.empezar(tb, wb, None)?);
        let (mut ca, mut cb) = match (ca, cb) {
            (Some(ca), Some(cb)) => (ca, cb),
            (ca, cb) => {
                for (c, t, w) in [(ca, &mut *ta, &mut *wa), (cb, &mut *tb, &mut *wb)] {
                    if let Some(mut c) = c {
                        self.seguir(t, w, &mut c, false)?;
                    }
                }
                return Ok(());
            }
        };
        let (mut hecha_a, mut hecha_b) = (false, false);
        while !hecha_a && !hecha_b {
            // Los dos dentro de un bloque Huffman: lo demás, por el camino normal.
            if !self.abrir(wa, &ca) {
                hecha_a = self.seguir(ta, wa, &mut ca, true)?;
                continue;
            }
            if !self.abrir(wb, &cb) {
                hecha_b = self.seguir(tb, wb, &mut cb, true)?;
                continue;
            }
            let cuales = unsafe {
                let (mut x, mut y) = (self.carril(ta, wa, &ca), self.carril(tb, wb, &cb));
                let cuales = decodificar_dos(&mut x, &mut y);
                ta.n = x.out.offset_from(x.base) as usize - VENTANA;
                tb.n = y.out.offset_from(y.base) as usize - VENTANA;
                cuales
            };
            if cuales & 1 != 0 {
                hecha_a = self.seguir(ta, wa, &mut ca, true)?;
            }
            if cuales & 2 != 0 {
                hecha_b = self.seguir(tb, wb, &mut cb, true)?;
            }
        }
        if !hecha_a {
            self.seguir(ta, wa, &mut ca, false)?;
        }
        if !hecha_b {
            self.seguir(tb, wb, &mut cb, false)?;
        }
        Ok(())
    }

    /// Carga la entrada de la zona y se coloca en su primer bloque. `None` si no le toca decodificar nada.
    fn empezar(&self, t: &mut Trozo, w: &mut Trabajador, desde: Option<u64>) -> io::Result<Option<Curso>> {
        let (ini_zona, fin_zona) = (t.i * self.zona, ((t.i + 1) * self.zona).min(self.len));
        let meta = if t.i + 1 == self.zonas { u64::MAX } else { fin_zona * 8 };
        t.n = 0;
        t.ini = desde;
        t.parada = Parada::Bloque;
        if let Some(b) = desde {
            t.fin = b;
            if b >= meta {
                return Ok(None); // el bloque anterior se comió la zona entera
            }
        }
        let e0 = desde.map_or(ini_zona, |b| b / 8);
        let mut c = Curso { e0, cargado: 0, meta: meta.saturating_sub(e0 * 8) };
        self.cargar(w, &mut c, fin_zona + MARGEN)?;
        let bit = match desde {
            Some(b) => b - e0 * 8,
            None => match buscar_bloque(&w.ent[..c.cargado], 0, (fin_zona - ini_zona) * 8) {
                Some(b) => b,
                None => return Ok(None),
            },
        };
        t.ini = Some(e0 * 8 + bit);
        w.z.reiniciar(bit);
        Ok(Some(c))
    }

    /// Carga la entrada de la zona hasta el byte `hasta` del flujo.
    fn cargar(&self, w: &mut Trabajador, c: &mut Curso, hasta: u64) -> io::Result<()> {
        let total = (hasta.min(self.len) - c.e0) as usize;
        if w.ent.len() < total + RELLENO {
            w.ent.resize(total + RELLENO, 0);
        }
        if total > c.cargado && leer_en(self.f, &mut w.ent[c.cargado..total], self.pos + c.e0 + c.cargado as u64)? < total - c.cargado {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        w.ent[total..total + RELLENO].fill(0);
        c.cargado = total;
        Ok(())
    }

    /// Con la entrada a medias se para antes: una cabecera tiene que caber entera.
    fn reserva(&self, c: &Curso) -> usize {
        if c.e0 + c.cargado as u64 == self.len {
            0
        } else {
            RESERVA
        }
    }

    /// Entra en el bloque que toca, si se puede ir por el camino rápido.
    fn abrir(&self, w: &mut Trabajador, c: &Curso) -> bool {
        let reserva = self.reserva(c);
        unsafe { w.z.abrir_bloque(w.ent.as_ptr(), c.cargado - reserva, reserva, c.meta) }
    }

    unsafe fn carril<'a>(&self, t: &'a mut Trozo, w: &'a mut Trabajador, c: &Curso) -> Carril<'a, u16> {
        let cap = t.sal.len() - VENTANA - COLA;
        let base = t.sal.as_mut_ptr();
        let (out, lim) = (base.add(VENTANA + t.n), base.add(VENTANA + cap));
        Carril { z: &mut w.z, ent: w.ent.as_ptr(), n: c.cargado - self.reserva(c), base, out, lim }
    }

    /// Sigue con la zona hasta acabarla o, con `un_bloque`, hasta el comienzo del bloque siguiente. Devuelve si la zona
    /// está acabada; entonces deja `t.parada` y `t.fin`.
    fn seguir(&self, t: &mut Trozo, w: &mut Trabajador, c: &mut Curso, un_bloque: bool) -> io::Result<bool> {
        loop {
            let reserva = self.reserva(c);
            let completo = reserva == 0;
            let parada = unsafe {
                let meta = c.meta;
                let mut x = self.carril(t, w, c);
                let p = if un_bloque {
                    // Uno más que donde está: si está al comienzo de un bloque, lo pasa entero. Salvo que ya sea de la zona
                    // siguiente.
                    let hasta = (x.z.bit + 1).min(meta);
                    x.z.decodificar(x.ent, x.n, reserva, &mut x.out, x.lim, x.base, hasta)
                } else {
                    decodificar_bloques(&mut x, reserva, meta)
                };
                t.n = x.out.offset_from(x.base) as usize - VENTANA;
                p
            };
            match parada {
                Parada::Lleno => {
                    let cap = t.sal.len() - VENTANA - COLA;
                    t.sal.resize(VENTANA + cap + cap / 2 + COLA, 0);
                }
                Parada::Entrada if !completo => {
                    let hasta = c.e0 + c.cargado as u64 + MARGEN * 4;
                    self.cargar(w, c, hasta)?;
                }
                Parada::Bloque if un_bloque && w.z.bit < c.meta => return Ok(false),
                p => {
                    t.parada = p;
                    t.fin = c.e0 * 8 + w.z.bit;
                    return Ok(true);
                }
            }
        }
    }

    /// Engancha en orden las zonas que ya estén listas. Se llama con el cerrojo echado.
    fn coser(&self, e: &mut Estado, w: &mut Trabajador) -> io::Result<()> {
        while !e.acabado {
            let Some(k) = e.listos.iter().position(|t| t.i == e.por_coser) else { break };
            let mut t = e.listos.swap_remove(k);
            let encaja = t.ini == Some(e.bit) && matches!(t.parada, Parada::Bloque | Parada::Fin);
            if !encaja {
                e.repetidas += 1;
                self.decodificar(&mut t, w, Some(e.bit))?;
                if !matches!(t.parada, Parada::Bloque | Parada::Fin) {
                    return Err(corrupto());
                }
            }
            e.bit = t.fin;
            e.por_coser += 1;
            e.acabado = t.parada == Parada::Fin;
            let previa = &e.ventana;
            let mut nueva = e.ventanas.pop().unwrap_or_else(|| Box::new([0; VENTANA]));
            let guardados = VENTANA.saturating_sub(t.n);
            nueva[..guardados].copy_from_slice(&previa[VENTANA - guardados..]);
            let cola = &t.sal[VENTANA + t.n - (VENTANA - guardados)..VENTANA + t.n];
            for (d, &s) in nueva[guardados..].iter_mut().zip(cola) {
                *d = if s & 0x8000 != 0 { previa[(s & 0x7FFF) as usize] } else { s as u8 };
            }
            let previa = std::mem::replace(&mut e.ventana, nueva);
            let (pos, n) = (e.pos, t.n as u64);
            e.pos += n;
            e.entregas.push_back(Cosido { trozo: t, ventana: previa, pos });
        }
        Ok(())
    }
}

/// Descomprime el flujo (zlib) que ocupa `len` bytes de `f` desde `pos` y lo entrega a trozos a `destino`.
pub fn descomprimir(f: &File, pos: u64, len: u64, cfg: Config, destino: &impl Destino) -> io::Result<Resumen> {
    let mut cab = [0u8; 2];
    leer_en(f, &mut cab, pos)?;
    if !cabecera_zlib(&cab) {
        return Err(corrupto());
    }
    let zona = cfg.zona.max(4096) as u64;
    let fl = Flujo { f, pos, len, zona, zonas: len.div_ceil(zona).max(1) };
    let hilos = cfg.hilos.clamp(1, fl.zonas as usize);
    let nuevo = || {
        let mut v = vec![0u16; VENTANA + cfg.zona * 3 + COLA];
        for (i, x) in v[..VENTANA].iter_mut().enumerate() {
            *x = 0x8000 | i as u16;
        }
        v
    };
    // Dos por hilo, que decodifica las zonas de dos en dos.
    let mut quedan_por_crear = 2 * hilos + cfg.espera;
    let estado = Mutex::new(Estado {
        proxima: 0,
        por_coser: 0,
        listos: Vec::new(),
        entregas: VecDeque::new(),
        libres: Vec::new(),
        ventanas: Vec::new(),
        ventana: Box::new([0; VENTANA]),
        bit: 16,
        pos: 0,
        acabado: false,
        en_curso: 0,
        error: None,
        repetidas: 0,
    });
    {
        let e = &mut estado.lock().unwrap();
        while quedan_por_crear > 0 {
            e.libres.push(Vec::new()); // se reservan al usarse
            quedan_por_crear -= 1;
        }
    }
    let aviso = Condvar::new();
    enum Tarea {
        /// La zona, y la siguiente si viene otro búfer.
        Decodificar(u64, Vec<u16>, Option<Vec<u16>>),
        Entregar(Cosido),
        Trabajar,
    }
    /// Si un hilo entra en pánico, los demás no pueden quedarse esperándolo.
    struct Guardia<'a>(&'a Mutex<Estado>, &'a Condvar);
    impl Drop for Guardia<'_> {
        fn drop(&mut self) {
            if std::thread::panicking() {
                self.0.lock().unwrap_or_else(|e| e.into_inner()).error.get_or_insert_with(corrupto);
                self.1.notify_all();
            }
        }
    }
    let trabajar = || {
        let _guardia = Guardia(&estado, &aviso);
        let mut w = Trabajador { ent: Vec::new(), z: Box::default(), tabla: vec![0u8; 65536].try_into().unwrap() };
        for i in 0..256 {
            w.tabla[i] = i as u8;
        }
        // Para la segunda zona de una pareja: su tabla no se usa.
        let mut w2 = Trabajador { ent: Vec::new(), z: Box::default(), tabla: Box::new([0; 65536]) };
        let mut e = estado.lock().unwrap();
        loop {
            let tarea = loop {
                if e.error.is_some() {
                    return;
                }
                if let Some(c) = e.entregas.pop_front() {
                    e.en_curso += 1;
                    break Tarea::Entregar(c);
                }
                if destino.pendiente() {
                    e.en_curso += 1;
                    break Tarea::Trabajar;
                }
                if e.acabado {
                    if e.en_curso == 0 {
                        aviso.notify_all();
                        return;
                    }
                } else if e.proxima < fl.zonas {
                    if let Some(b) = if destino.lleno() { None } else { e.libres.pop() } {
                        // De dos en dos: un hilo saca más entrelazando dos zonas (véase `decodificar_dos`).
                        let otro = if e.proxima + 1 < fl.zonas { e.libres.pop() } else { None };
                        e.proxima += 1 + otro.is_some() as u64;
                        break Tarea::Decodificar(e.proxima - 1 - otro.is_some() as u64, b, otro);
                    }
                } else if e.por_coser == fl.zonas {
                    e.error = Some(corrupto()); // se acabó la entrada sin bloque final
                    aviso.notify_all();
                    return;
                }
                e = aviso.wait(e).unwrap();
            };
            drop(e);
            match tarea {
                Tarea::Decodificar(i, sal, otra) => {
                    let trozo = |i, sal: Vec<u16>| Trozo { i, sal: if sal.is_empty() { nuevo() } else { sal }, n: 0, ini: None, fin: 0, parada: Parada::Error };
                    let mut t = trozo(i, sal);
                    let mut t2 = otra.map(|s| trozo(i + 1, s));
                    let r = match &mut t2 {
                        Some(t2) => fl.decodificar_par((&mut t, &mut w), (t2, &mut w2)),
                        None => fl.decodificar(&mut t, &mut w, if i == 0 { Some(16) } else { None }),
                    };
                    e = estado.lock().unwrap();
                    e.listos.push(t);
                    e.listos.extend(t2);
                    let antes = e.entregas.len();
                    if let Err(x) = r.and_then(|_| fl.coser(&mut e, &mut w)) {
                        e.error = Some(x);
                        aviso.notify_all();
                        return;
                    }
                    if e.acabado {
                        aviso.notify_all();
                    } else {
                        // Una entrega la hace este mismo hilo; para las demás hay que despertar a otros.
                        for _ in antes + 1..e.entregas.len() {
                            aviso.notify_one();
                        }
                    }
                }
                Tarea::Entregar(c) => {
                    w.tabla[0x8000..].copy_from_slice(&c.ventana[..]);
                    destino.recibir(c.pos, &c.trozo.sal[VENTANA..VENTANA + c.trozo.n], &w.tabla);
                    e = estado.lock().unwrap();
                    e.libres.push(c.trozo.sal);
                    e.ventanas.push(c.ventana);
                    e.en_curso -= 1;
                    if destino.pendiente() {
                        aviso.notify_all();
                    } else {
                        aviso.notify_one();
                    }
                }
                Tarea::Trabajar => {
                    destino.trabajar();
                    e = estado.lock().unwrap();
                    e.en_curso -= 1;
                    // Puede haber más que hacer, o haber sitio para más.
                    aviso.notify_all();
                }
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 1..hilos {
            s.spawn(trabajar);
        }
        trabajar();
    });
    let e = estado.into_inner().unwrap();
    match e.error {
        Some(x) => Err(x),
        None => Ok(Resumen { bytes: e.pos, zonas: fl.zonas, repetidas: e.repetidas }),
    }
}

/// Escribe el flujo en un búfer del tamaño exacto, desde todos los hilos a la vez.
struct Memoria {
    p: *mut u8,
    n: u64,
}
unsafe impl Sync for Memoria {}
impl Destino for Memoria {
    fn recibir(&self, pos: u64, datos: &[u16], tabla: &Tabla) {
        let k = (datos.len() as u64).min(self.n.saturating_sub(pos)) as usize;
        if k > 0 {
            // Cada trozo del flujo se entrega una sola vez: nadie más escribe aquí.
            let sal = unsafe { std::slice::from_raw_parts_mut(self.p.add(pos as usize), k) };
            a_bytes(&datos[..k], tabla, sal);
        }
    }
}

/// Descomprime en paralelo un flujo cuyo tamaño se conoce de antemano. Si da menos bytes, devuelve los que haya.
pub fn descomprimir_en_memoria(f: &File, pos: u64, len: u64, cfg: Config, n: usize) -> io::Result<Vec<u8>> {
    let mut v = vec![0u8; n];
    let r = descomprimir(f, pos, len, cfg, &Memoria { p: v.as_mut_ptr(), n: n as u64 })?;
    v.truncate(r.bytes.min(n as u64) as usize);
    Ok(v)
}
