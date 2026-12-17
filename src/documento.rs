//! El fichero PDF: tabla de referencias cruzadas, objetos indirectos, object streams y filtros.
//!
//! Nada se carga hasta que se pide. Las tablas xref clásicas ni siquiera se leen: se comprueba dónde están y cada
//! entrada, que ocupa 20 bytes exactos, se consulta en el fichero.
use crate::flujo::{descomprimir, descomprimir_en_memoria, leer_en, Config, Destino, Tabla};
use crate::inflar::{inflar_zlib_en, Inflador, RELLENO};
use crate::objeto::{Dic, Fallo, Flujo, Lexer, Obj};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct Error(pub String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error(e.to_string())
    }
}
pub type Res<T> = Result<T, Error>;
pub fn error<T>(m: impl Into<String>) -> Res<T> {
    Err(Error(m.into()))
}

/// Un flujo de este tamaño o más se descomprime con todos los hilos.
const GRANDE: u64 = 1 << 20;
/// Lo máximo que se descomprime a memoria de una vez.
const MAX_MEMORIA: usize = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Entrada {
    Libre,
    En(u64),
    Dentro { flujo: u32, indice: u32 },
}

enum Seccion {
    /// Tabla clásica: `n` entradas de 20 bytes desde `pos`.
    Tabla { primero: u32, n: u32, pos: u64 },
    /// Las de una tabla cuyas líneas no miden 20 bytes, ya leídas.
    Leida { primero: u32, entradas: Vec<Entrada> },
    Flujo { tramos: Vec<(u32, u32, usize)>, w: [usize; 3], datos: Vec<u8> },
}

/// Un object stream descomprimido.
#[derive(Default)]
pub struct Contenedor {
    pub datos: Vec<u8>,
    /// Número de objeto y posición en `datos`.
    pub indice: Vec<(u32, u32)>,
}

/// Lo que se reutiliza al descomprimir muchos flujos seguidos.
#[derive(Default)]
pub struct Taller {
    z: Box<Inflador>,
    ent: Vec<u8>,
}

pub struct Documento {
    f: File,
    len: u64,
    /// El fichero entero, si es pequeño: ahorra una lectura por objeto.
    entero: Option<Vec<u8>>,
    secciones: Vec<Seccion>,
    pub trailer: Dic,
    objetos: Mutex<HashMap<u32, Obj>>,
    contenedores: Mutex<Vec<(u32, Arc<Contenedor>)>>,
    pub(crate) indice: std::sync::OnceLock<Option<crate::arbol::Indice>>,
}

const CONTENEDORES: usize = 32;
/// Hasta este tamaño un fichero se lee de una vez.
const PEQUENO: u64 = 1 << 18;

impl Documento {
    pub fn abrir(ruta: impl AsRef<Path>) -> Res<Documento> {
        let f = File::open(ruta)?;
        let len = f.metadata()?.len();
        let mut d = Documento {
            f,
            len,
            entero: None,
            secciones: Vec::new(),
            trailer: Dic::default(),
            objetos: Mutex::default(),
            contenedores: Mutex::default(),
            indice: Default::default(),
        };
        if len <= PEQUENO {
            let mut v = vec![0u8; len as usize];
            if leer_en(&d.f, &mut v, 0)? == v.len() {
                d.entero = Some(v);
            }
        }
        let cola = len.min(2048);
        let mut fin = vec![0u8; cola as usize];
        d.leer(&mut fin, len - cola)?;
        let k = fin.windows(9).rposition(|w| w == b"startxref").ok_or(Error("no es un PDF: falta startxref".into()))?;
        let xref = Lexer::nuevo(&fin, k + 9, true).natural().map_err(|_| Error("startxref inválido".into()))?;
        d.leer_xref(xref)?;
        if d.trailer.tiene("Encrypt") {
            return error("el PDF está cifrado, y eso aún no se admite");
        }
        Ok(d)
    }

    pub fn fichero(&self) -> &File {
        &self.f
    }
    /// Como `leer_en`.
    fn leer(&self, b: &mut [u8], pos: u64) -> Res<usize> {
        let Some(v) = &self.entero else { return Ok(leer_en(&self.f, b, pos)?) };
        let v = &v[(pos.min(v.len() as u64)) as usize..];
        let n = v.len().min(b.len());
        b[..n].copy_from_slice(&v[..n]);
        Ok(n)
    }

    // ------------------------------------------------------------------------------------------ xref

    fn leer_xref(&mut self, inicio: u64) -> Res<()> {
        let (mut pendientes, mut vistas) = (vec![inicio], HashSet::new());
        while let Some(pos) = pendientes.pop() {
            if !vistas.insert(pos) {
                continue;
            }
            let dic = self.con_datos(pos, 4096, |l| {
                l.saltar_blancos();
                if l.d[l.p..].first().is_some_and(|c| c.is_ascii_digit()) {
                    return Ok(None);
                }
                if l.clave(b"xref")? { Ok(Some(l.p)) } else { Err(Fallo::Sintaxis) }
            });
            let dic = match dic {
                Ok(Some(p)) => self.leer_tabla(pos + p as u64)?,
                Ok(None) => self.leer_xref_en_flujo(pos)?,
                Err(_) => return error(format!("no hay una tabla xref en la posición {pos}")),
            };
            // En la pila, lo último es lo primero: XRefStm manda sobre Prev.
            pendientes.extend(dic.get("Prev").ent().map(|p| p as u64));
            pendientes.extend(dic.get("XRefStm").ent().map(|p| p as u64));
            if self.trailer.0.is_empty() {
                self.trailer = dic;
            }
        }
        Ok(())
    }

    fn leer_tabla(&mut self, mut pos: u64) -> Res<Dic> {
        loop {
            // Cabecera de subsección, o el trailer.
            let (cab, p) = self.con_datos(pos, 1024, |l| {
                if l.clave(b"trailer")? {
                    return Ok(((0, 0, Some(l.objeto()?)), 0));
                }
                let (a, n) = (l.natural()?, l.natural()?);
                l.saltar_blancos();
                Ok(((a, n, None), l.p))
            })?;
            match cab {
                (.., Some(Obj::Dic(d))) => return Ok((*d).clone()),
                (.., Some(_)) => return error("el trailer no es un diccionario"),
                (a, n, None) => {
                    let (Ok(a), Ok(n)) = (u32::try_from(a), u32::try_from(n)) else { return error("xref inválida") };
                    let ini = pos + p as u64;
                    if n == 0 {
                        pos = ini;
                        continue;
                    }
                    let fin = ini + n as u64 * 20;
                    if self.entrada_de_tabla(ini).is_some() && self.entrada_de_tabla(fin - 20).is_some() && self.sigue_tabla(fin) {
                        self.secciones.push(Seccion::Tabla { primero: a, n, pos: ini });
                        pos = fin;
                    } else {
                        let (entradas, fin) = self.leer_entradas(ini, n)?;
                        self.secciones.push(Seccion::Leida { primero: a, entradas });
                        pos = fin;
                    }
                }
            }
        }
    }
    /// ¿Hay en `pos` otra subsección o el trailer?
    fn sigue_tabla(&self, pos: u64) -> bool {
        self.con_datos(pos, 64, |l| Ok(l.clave(b"trailer")? || (l.natural().is_ok() && l.natural().is_ok() && l.natural().is_ok())))
            .unwrap_or(false)
    }
    fn entrada_de_tabla(&self, pos: u64) -> Option<Entrada> {
        let mut b = [0u8; 20];
        if self.leer(&mut b, pos).ok()? < 18 || b[10] != b' ' || b[16] != b' ' {
            return None;
        }
        let v = b[..10].iter().try_fold(0u64, |v, c| c.is_ascii_digit().then(|| v * 10 + (c - b'0') as u64))?;
        match b[17] {
            b'n' => Some(Entrada::En(v)),
            b'f' => Some(Entrada::Libre),
            _ => None,
        }
    }
    fn leer_entradas(&self, ini: u64, n: u32) -> Res<(Vec<Entrada>, u64)> {
        if n as u64 > self.len / 12 {
            return error("xref inválida");
        }
        let (v, p) = self.con_datos(ini, n as usize * 20 + 64, |l| {
            let mut v = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let pos = l.natural()?;
                l.natural()?;
                v.push(if l.clave(b"n")? {
                    Entrada::En(pos)
                } else if l.clave(b"f")? {
                    Entrada::Libre
                } else {
                    return Err(Fallo::Sintaxis);
                });
            }
            Ok((v, l.p))
        })?;
        Ok((v, ini + p as u64))
    }

    fn leer_xref_en_flujo(&mut self, pos: u64) -> Res<Dic> {
        let (_, Obj::Flujo(fl)) = self.objeto_en(pos)? else { return error("la xref no es un flujo") };
        let d = &fl.dic;
        let w: Vec<usize> = d.get("W").lista().unwrap_or(&[]).iter().filter_map(|o| o.ent().map(|v| v as usize)).collect();
        let Ok(w) = <[usize; 3]>::try_from(w) else { return error("xref: /W inválido") };
        let fila = w.iter().fold(0usize, |a, &b| a.saturating_add(b));
        if w.iter().any(|&x| x > 8) || fila == 0 {
            return error("xref: /W inválido");
        }
        let size = d.get("Size").clone();
        let index = match d.get("Index") {
            Obj::Lista(l) => l.to_vec(),
            _ => vec![Obj::Ent(0), size],
        };
        let (mut tramos, mut filas) = (Vec::new(), 0usize);
        for p in index.chunks_exact(2) {
            let (Some(a), Some(n)) = (p[0].ent().and_then(|v| u32::try_from(v).ok()), p[1].ent().and_then(|v| u32::try_from(v).ok()))
            else {
                return error("xref: /Index inválido");
            };
            tramos.push((a, n, filas));
            filas += n as usize;
        }
        let datos = self.datos_de(&fl, Some(filas * fila), 0)?;
        self.secciones.push(Seccion::Flujo { tramos, w, datos });
        Ok(fl.dic.clone())
    }

    pub fn entrada(&self, num: u32) -> Entrada {
        for s in &self.secciones {
            match s {
                Seccion::Tabla { primero, n, pos } => {
                    if num >= *primero && num - primero < *n {
                        return self.entrada_de_tabla(pos + (num - primero) as u64 * 20).unwrap_or(Entrada::Libre);
                    }
                }
                Seccion::Leida { primero, entradas } => {
                    if let Some(e) = num.checked_sub(*primero).and_then(|k| entradas.get(k as usize)) {
                        return *e;
                    }
                }
                Seccion::Flujo { tramos, w, datos } => {
                    for &(a, n, base) in tramos {
                        if num >= a && num - a < n {
                            match fila(w, datos, base + (num - a) as usize) {
                                Some(e) => return e,
                                None => break,
                            }
                        }
                    }
                }
            }
        }
        Entrada::Libre
    }

    /// Un número mayor que el de cualquier objeto.
    pub fn num_objetos(&self) -> u32 {
        let fin = |a: u32, n: usize| (a as u64 + n as u64).min(u32::MAX as u64) as u32;
        let max = |s: &Seccion| match s {
            Seccion::Tabla { primero, n, .. } => fin(*primero, *n as usize),
            Seccion::Leida { primero, entradas } => fin(*primero, entradas.len()),
            Seccion::Flujo { tramos, w, datos } => {
                // Lo que diga /Index, pero sin pasar de las filas que hay de verdad.
                let filas = datos.len() / w.iter().sum::<usize>();
                tramos.iter().map(|&(a, n, b)| fin(a, (n as usize).min(filas.saturating_sub(b)))).max().unwrap_or(0)
            }
        };
        self.secciones.iter().map(max).max().unwrap_or(0)
    }

    /// Los números de todos los object streams que cita la xref.
    pub fn numeros_de_contenedores(&self) -> Vec<u32> {
        let n = self.num_objetos() as usize;
        let total = Mutex::new(vec![0u64; n / 64 + 1]);
        for s in &self.secciones {
            let Seccion::Flujo { w, datos, .. } = s else { continue };
            const PARTE: usize = 1 << 17;
            let filas = datos.len() / w.iter().sum::<usize>();
            crate::hilos::paralelo(filas.div_ceil(PARTE), || (), |_, k| {
                let mut vistos = vec![0u64; n / 64 + 1];
                for i in k * PARTE..((k + 1) * PARTE).min(filas) {
                    if let Some(Entrada::Dentro { flujo, .. }) = fila(w, datos, i) {
                        if (flujo as usize) < n {
                            vistos[flujo as usize / 64] |= 1 << (flujo % 64);
                        }
                    }
                }
                for (a, b) in total.lock().unwrap().iter_mut().zip(vistos) {
                    *a |= b;
                }
            });
        }
        let v = total.into_inner().unwrap();
        (0..n as u32).filter(|&i| v[i as usize / 64] >> (i % 64) & 1 == 1).collect()
    }

    // ------------------------------------------------------------------------------------------ objetos

    /// Aplica `f` a los datos desde `pos`, con un búfer que crece hasta que le basten.
    fn con_datos<T>(&self, pos: u64, primero: usize, mut f: impl FnMut(&mut Lexer) -> Result<T, Fallo>) -> Res<T> {
        if pos >= self.len {
            return error(format!("la posición {pos} está fuera del fichero"));
        }
        let (mut b, mut n) = (Vec::new(), 0);
        loop {
            let quiero = (primero << (n as u32 * 2)).min((self.len - pos) as usize);
            let habia = b.len();
            b.resize(quiero, 0);
            if self.leer(&mut b[habia..], pos + habia as u64)? < quiero - habia {
                return error("el fichero se ha acortado mientras se leía");
            }
            let completo = pos + quiero as u64 == self.len;
            match f(&mut Lexer::nuevo(&b, 0, completo)) {
                Ok(t) => return Ok(t),
                Err(Fallo::Falta) if !completo => n += 1,
                Err(_) => return error(format!("sintaxis inválida en la posición {pos}")),
            }
        }
    }

    /// El objeto indirecto que empieza en `pos`, con su número.
    fn objeto_en(&self, pos: u64) -> Res<(u32, Obj)> {
        self.con_datos(pos, 1024, |l| {
            let num = l.natural()?;
            l.natural()?;
            if !l.clave(b"obj")? {
                return Err(Fallo::Sintaxis);
            }
            let o = l.objeto()?;
            if let Obj::Dic(d) = &o {
                if l.clave(b"stream")? {
                    match l.d.get(l.p..l.p + 2).ok_or(Fallo::Falta)? {
                        b"\r\n" => l.p += 2,
                        [b'\n' | b'\r', _] => l.p += 1,
                        _ => return Err(Fallo::Sintaxis),
                    }
                    return Ok((num as u32, Obj::Flujo(Arc::new(Flujo { dic: (**d).clone(), pos: pos + l.p as u64 }))));
                }
            }
            Ok((num as u32, o))
        })
    }

    /// El objeto `num`. Nulo si no existe.
    pub fn objeto(&self, num: u32) -> Res<Obj> {
        self.objeto_prof(num, 0)
    }
    fn objeto_prof(&self, num: u32, nivel: u32) -> Res<Obj> {
        if let Some(o) = self.objetos.lock().unwrap().get(&num) {
            return Ok(o.clone());
        }
        if nivel > 16 {
            return error("referencias circulares");
        }
        let o = match self.entrada(num) {
            Entrada::Libre => Obj::Nulo,
            Entrada::En(pos) => {
                let (n, o) = self.objeto_en(pos)?;
                if n != num {
                    return error(format!("la xref sitúa el objeto {num} donde está el {n}"));
                }
                o
            }
            Entrada::Dentro { flujo, indice } => self.contenedor_prof(flujo, nivel + 1)?.objeto(num, indice as usize)?,
        };
        self.objetos.lock().unwrap().insert(num, o.clone());
        Ok(o)
    }

    /// Sigue las referencias hasta un valor directo.
    pub fn resolver(&self, o: &Obj) -> Res<Obj> {
        self.resolver_prof(o, 0)
    }
    fn resolver_prof(&self, o: &Obj, nivel: u32) -> Res<Obj> {
        let mut o = o.clone();
        for _ in 0..32 {
            match o {
                Obj::Ref(n) => o = self.objeto_prof(n, nivel)?,
                _ => return Ok(o),
            }
        }
        error("referencias circulares")
    }
    /// El valor de una clave, ya resuelto.
    pub fn get(&self, d: &Dic, clave: &str) -> Res<Obj> {
        self.resolver(d.get(clave))
    }

    pub fn contenedor(&self, num: u32) -> Res<Arc<Contenedor>> {
        self.contenedor_prof(num, 0)
    }
    fn contenedor_prof(&self, num: u32, nivel: u32) -> Res<Arc<Contenedor>> {
        {
            let mut c = self.contenedores.lock().unwrap();
            if let Some(k) = c.iter().position(|x| x.0 == num) {
                let x = c.remove(k);
                c.push(x);
                return Ok(c.last().unwrap().1.clone());
            }
        }
        let mut c = Contenedor::default();
        self.leer_contenedor(num, nivel, &mut Taller::default(), &mut c)?;
        let c = Arc::new(c);
        let mut v = self.contenedores.lock().unwrap();
        if v.len() >= CONTENEDORES {
            v.remove(0);
        }
        v.push((num, c.clone()));
        Ok(c)
    }
    /// Descomprime un object stream en `c`, sin guardarlo en la caché.
    pub(crate) fn leer_contenedor(&self, num: u32, nivel: u32, t: &mut Taller, c: &mut Contenedor) -> Res<()> {
        // Un object stream no puede estar dentro de otro.
        let Entrada::En(pos) = self.entrada(num) else { return error(format!("el object stream {num} no existe")) };
        let (_, Obj::Flujo(fl)) = self.objeto_en(pos)? else { return error(format!("el objeto {num} no es un object stream")) };
        let ent = |k: &str| -> Res<usize> {
            match self.resolver_prof(fl.dic.get(k), nivel + 1)?.ent() {
                Some(v) if (0..1 << 31).contains(&v) => Ok(v as usize),
                _ => error(format!("object stream {num}: /{k} inválido")),
            }
        };
        let (n, primero) = (ent("N")?, ent("First")?);
        self.datos_con(&fl, None, nivel + 1, t, &mut c.datos)?;
        let (datos, indice) = (&c.datos, &mut c.indice);
        if primero > datos.len() || n > primero {
            return error(format!("object stream {num}: cabecera inválida"));
        }
        let mut l = Lexer::nuevo(&datos[..primero], 0, true);
        indice.clear();
        for _ in 0..n {
            match (l.natural(), l.natural()) {
                (Ok(a), Ok(b)) if a <= u32::MAX as u64 && b <= (datos.len() - primero) as u64 => {
                    indice.push((a as u32, (primero + b as usize) as u32));
                }
                _ => return error(format!("object stream {num}: índice inválido")),
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------------------------------ flujos

    /// Dónde están los datos del flujo en el fichero y cuánto ocupan.
    pub fn situar(&self, fl: &Flujo) -> Res<(u64, u64)> {
        self.situar_prof(fl, 0)
    }
    fn situar_prof(&self, fl: &Flujo, nivel: u32) -> Res<(u64, u64)> {
        match self.resolver_prof(fl.dic.get("Length"), nivel + 1)?.ent() {
            Some(n) if n >= 0 && fl.pos + n as u64 <= self.len => Ok((fl.pos, n as u64)),
            _ => error("flujo con /Length inválido"),
        }
    }

    /// Los filtros del flujo, en orden, con sus parámetros.
    pub fn filtros(&self, fl: &Flujo) -> Res<Vec<(Arc<[u8]>, Obj)>> {
        self.filtros_prof(fl, 0)
    }
    fn filtros_prof(&self, fl: &Flujo, nivel: u32) -> Res<Vec<(Arc<[u8]>, Obj)>> {
        let f = self.resolver_prof(fl.dic.get("Filter"), nivel + 1)?;
        let p = self.resolver_prof(fl.dic.get("DecodeParms"), nivel + 1)?;
        let nombres = match &f {
            Obj::Nulo => return Ok(Vec::new()),
            Obj::Lista(l) => l.iter().map(|o| self.resolver_prof(o, nivel + 1)).collect::<Res<Vec<_>>>()?,
            o => vec![o.clone()],
        };
        nombres
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                let Obj::Nombre(n) = n else { return error("/Filter inválido") };
                let p = match &p {
                    Obj::Lista(l) => self.resolver_prof(l.get(i).unwrap_or(&Obj::Nulo), nivel + 1)?,
                    o => o.clone(),
                };
                Ok((n, p))
            })
            .collect()
    }

    /// Si el único filtro es un Flate sin predictor: se puede ir usando mientras se descomprime.
    pub fn es_flate_simple(&self, fl: &Flujo) -> Res<bool> {
        Ok(matches!(&self.filtros(fl)?[..], [(n, p)] if (**n == *b"FlateDecode" || **n == *b"Fl") && predictor(p) == 1))
    }

    /// Los datos del flujo con todos los filtros quitados.
    pub fn datos(&self, fl: &Flujo) -> Res<Vec<u8>> {
        self.datos_de(fl, None, 0)
    }
    fn datos_de(&self, fl: &Flujo, esperados: Option<usize>, nivel: u32) -> Res<Vec<u8>> {
        let mut v = Vec::new();
        self.datos_con(fl, esperados, nivel, &mut Taller::default(), &mut v)?;
        Ok(v)
    }
    /// Deja los datos en `sal`, que conserva su memoria de una vez para otra.
    fn datos_con(&self, fl: &Flujo, esperados: Option<usize>, nivel: u32, t: &mut Taller, sal: &mut Vec<u8>) -> Res<()> {
        let (pos, len) = self.situar_prof(fl, nivel)?;
        let filtros = self.filtros_prof(fl, nivel)?;
        let es_flate = |n: &[u8]| n == b"FlateDecode" || n == b"Fl";
        let mut resto = &filtros[..];
        match filtros.split_first() {
            Some(((n, p), otros)) if es_flate(n) && len >= GRANDE => {
                let cfg = Config { zona: 256 * 1024, ..Config::default() };
                // Deflate no comprime más de 1032 veces: un tamaño mayor es mentira.
                let directo = esperados.filter(|&e| predictor(p) == 1 && otros.is_empty() && e as u64 <= len * 1032);
                *sal = match directo {
                    Some(e) => descomprimir_en_memoria(&self.f, pos, len, cfg, e)?,
                    None => {
                        let t = Trozos(Mutex::default());
                        descomprimir(&self.f, pos, len, cfg, &t)?;
                        t.juntar()
                    }
                };
                deshacer_predictor(sal, p)?;
                resto = otros;
            }
            _ => {
                let v = if filtros.is_empty() { &mut *sal } else { &mut t.ent };
                v.resize(len as usize, 0);
                if self.leer(v, pos)? < len as usize {
                    return error("flujo truncado");
                }
            }
        }
        for (i, (n, p)) in resto.iter().enumerate() {
            if !es_flate(n) {
                return error(format!("filtro {} aún no admitido", String::from_utf8_lossy(n)));
            }
            if i > 0 || resto.len() < filtros.len() {
                std::mem::swap(&mut t.ent, sal);
            }
            t.ent.resize(t.ent.len() + RELLENO, 0);
            if !inflar_zlib_en(&t.ent, &mut t.z, MAX_MEMORIA, sal) {
                return error("flujo Deflate corrupto");
            }
            deshacer_predictor(sal, p)?;
        }
        Ok(())
    }
}

fn fila(w: &[usize; 3], datos: &[u8], i: usize) -> Option<Entrada> {
    let n = w[0] + w[1] + w[2];
    let f = datos.get(i * n..(i + 1) * n)?;
    let campo = |a: usize, k: usize| f[a..a + k].iter().fold(0u64, |v, &b| v << 8 | b as u64);
    let tipo = if w[0] == 0 { 1 } else { campo(0, w[0]) };
    let (b, c) = (campo(w[0], w[1]), campo(w[0] + w[1], w[2]));
    Some(match tipo {
        1 => Entrada::En(b),
        2 if b <= u32::MAX as u64 && c <= u32::MAX as u64 => Entrada::Dentro { flujo: b as u32, indice: c as u32 },
        _ => Entrada::Libre,
    })
}

impl Contenedor {
    fn objeto(&self, num: u32, i: usize) -> Res<Obj> {
        let p = match self.indice.get(i) {
            Some(x) if x.0 == num => x.1,
            _ => match self.indice.iter().find(|x| x.0 == num) {
                Some(x) => x.1,
                None => return error(format!("el objeto {num} no está en su object stream")),
            },
        };
        Lexer::nuevo(&self.datos, p as usize, true).objeto().map_err(|_| Error(format!("objeto {num}: sintaxis inválida")))
    }
}

/// Junta en memoria un flujo de tamaño desconocido.
struct Trozos(Mutex<Vec<(u64, Vec<u8>)>>);
impl Destino for Trozos {
    fn recibir(&self, pos: u64, datos: &[u16], tabla: &Tabla) {
        let v = datos.iter().map(|&s| tabla[s as usize]).collect();
        self.0.lock().unwrap().push((pos, v));
    }
}
impl Trozos {
    fn juntar(self) -> Vec<u8> {
        let mut t = self.0.into_inner().unwrap();
        t.sort_unstable_by_key(|x| x.0);
        let mut v = Vec::with_capacity(t.iter().map(|x| x.1.len()).sum());
        for (_, x) in t {
            v.extend(x);
        }
        v
    }
}

fn predictor(p: &Obj) -> i64 {
    p.dic().and_then(|d| d.get("Predictor").ent()).unwrap_or(1)
}

/// Predictores de PNG y el 2 de TIFF con 8 bits (7.4.4.4).
fn deshacer_predictor(v: &mut Vec<u8>, p: &Obj) -> Res<()> {
    let pred = predictor(p);
    if pred == 1 {
        return Ok(());
    }
    let k = |n: &str, def: i64| p.dic().map_or(&Obj::Nulo, |d| d.get(n)).ent().unwrap_or(def).clamp(1, 1 << 24) as usize;
    let (col, bits, colu) = (k("Colors", 1), k("BitsPerComponent", 8), k("Columns", 1));
    let bpp = (col * bits).div_ceil(8);
    let fila = (col * bits * colu).div_ceil(8);
    if pred == 2 {
        if bits != 8 {
            return error("predictor TIFF con muestras que no son de 8 bits");
        }
        for f in v.chunks_mut(fila) {
            for i in bpp..f.len() {
                f[i] = f[i].wrapping_add(f[i - bpp]);
            }
        }
        return Ok(());
    }
    if !(10..=15).contains(&pred) {
        return error("predictor desconocido");
    }
    let mut sal = Vec::with_capacity(v.len());
    let mut previa = vec![0u8; fila];
    for f in v.chunks_mut(fila + 1) {
        let (tipo, f) = f.split_first_mut().unwrap();
        for i in 0..f.len() {
            let a = if i >= bpp { f[i - bpp] } else { 0 };
            let (b, c) = (previa[i], if i >= bpp { previa[i - bpp] } else { 0 });
            f[i] = f[i].wrapping_add(match tipo {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                4 => {
                    let q = a as i32 + b as i32 - c as i32;
                    let (da, db, dc) = ((q - a as i32).abs(), (q - b as i32).abs(), (q - c as i32).abs());
                    if da <= db && da <= dc { a } else if db <= dc { b } else { c }
                }
                _ => return error("predictor PNG inválido"),
            });
        }
        previa[..f.len()].copy_from_slice(f);
        sal.extend_from_slice(f);
    }
    *v = sal;
    Ok(())
}
