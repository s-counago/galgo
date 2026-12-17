//! Objetos PDF (ISO 32000-2, 7.2 y 7.3) y su analizador.
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Obj {
    #[default]
    Nulo,
    Bool(bool),
    Ent(i64),
    Real(f64),
    Cadena(Arc<[u8]>),
    /// Sin la barra y con los `#xx` ya resueltos.
    Nombre(Arc<[u8]>),
    Lista(Arc<[Obj]>),
    Dic(Arc<Dic>),
    Flujo(Arc<Flujo>),
    Ref(u32),
}

/// Pares en el orden del fichero. Los diccionarios de un PDF son pequeños: buscar en fila gana a una tabla.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Dic(pub Vec<(Arc<[u8]>, Obj)>);

#[derive(Clone, Debug, PartialEq)]
pub struct Flujo {
    pub dic: Dic,
    /// Posición de los datos en el fichero.
    pub pos: u64,
}

impl Dic {
    /// El valor tal cual está, sin seguir referencias. Nulo si no existe, que para la especificación es lo mismo.
    pub fn get(&self, clave: &str) -> &Obj {
        // Con claves repetidas vale la última, como en casi todos los lectores.
        self.0.iter().rev().find(|(k, _)| **k == *clave.as_bytes()).map_or(&Obj::Nulo, |(_, v)| v)
    }
    pub fn tiene(&self, clave: &str) -> bool {
        *self.get(clave) != Obj::Nulo
    }
}

impl Obj {
    pub fn num(&self) -> Option<f64> {
        match *self {
            Obj::Ent(i) => Some(i as f64),
            Obj::Real(r) => Some(r),
            _ => None,
        }
    }
    pub fn ent(&self) -> Option<i64> {
        match *self {
            Obj::Ent(i) => Some(i),
            // Hay generadores que escriben enteros como 3.0.
            Obj::Real(r) if r.fract() == 0.0 && r.abs() < 9e15 => Some(r as i64),
            _ => None,
        }
    }
    /// El diccionario, también si es el de un flujo.
    pub fn dic(&self) -> Option<&Dic> {
        match self {
            Obj::Dic(d) => Some(d),
            Obj::Flujo(f) => Some(&f.dic),
            _ => None,
        }
    }
    pub fn lista(&self) -> Option<&[Obj]> {
        match self {
            Obj::Lista(l) => Some(l),
            _ => None,
        }
    }
    pub fn es_nombre(&self, n: &str) -> bool {
        matches!(self, Obj::Nombre(x) if **x == *n.as_bytes())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallo {
    /// Se acabaron los datos: con un búfer mayor podría salir bien.
    Falta,
    Sintaxis,
}
type Res<T> = Result<T, Fallo>;

const PROFUNDIDAD: u32 = 256;

pub fn es_blanco(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}
fn es_delimitador(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}
fn es_regular(c: u8) -> bool {
    !es_blanco(c) && !es_delimitador(c)
}
fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

#[derive(Clone)]
pub struct Lexer<'a> {
    pub d: &'a [u8],
    pub p: usize,
    /// Los datos acaban aquí de verdad. Si no, llegar al final es `Falta`: el último elemento podría seguir.
    pub completo: bool,
}

impl<'a> Lexer<'a> {
    pub fn nuevo(d: &'a [u8], p: usize, completo: bool) -> Self {
        Lexer { d, p, completo }
    }
    fn ver(&self) -> Res<u8> {
        self.d.get(self.p).copied().ok_or(Fallo::Falta)
    }
    pub fn saltar_blancos(&mut self) {
        while let Some(&c) = self.d.get(self.p) {
            if es_blanco(c) {
                self.p += 1;
            } else if c == b'%' {
                while self.d.get(self.p).is_some_and(|&c| c != 10 && c != 13) {
                    self.p += 1;
                }
            } else {
                break;
            }
        }
    }
    /// Una tira de caracteres regulares: número, palabra clave o el cuerpo de un nombre.
    pub(crate) fn palabra(&mut self) -> Res<&'a [u8]> {
        let a = self.p;
        while self.d.get(self.p).is_some_and(|&c| es_regular(c)) {
            self.p += 1;
        }
        if self.p == self.d.len() && !self.completo {
            return Err(Fallo::Falta);
        }
        Ok(&self.d[a..self.p])
    }
    /// La palabra clave que viene, si es `s`.
    pub fn clave(&mut self, s: &[u8]) -> Res<bool> {
        self.saltar_blancos();
        let antes = self.p;
        if self.palabra()? == s {
            return Ok(true);
        }
        self.p = antes;
        Ok(false)
    }
    /// Un entero sin signo.
    pub fn natural(&mut self) -> Res<u64> {
        self.saltar_blancos();
        let t = self.palabra()?;
        if t.is_empty() {
            return Err(if self.p >= self.d.len() { Fallo::Falta } else { Fallo::Sintaxis });
        }
        t.iter().try_fold(0u64, |v, &c| {
            let d = (c as char).to_digit(10).ok_or(Fallo::Sintaxis)?;
            v.checked_mul(10).and_then(|v| v.checked_add(d as u64)).ok_or(Fallo::Sintaxis)
        })
    }
    pub fn nombre(&mut self) -> Res<Arc<[u8]>> {
        self.p += 1;
        let t = self.palabra()?;
        if !t.contains(&b'#') {
            return Ok(t.into());
        }
        let (mut v, mut i) = (Vec::with_capacity(t.len()), 0);
        while i < t.len() {
            match (t[i], t.get(i + 1).and_then(|&c| hex(c)), t.get(i + 2).and_then(|&c| hex(c))) {
                (b'#', Some(a), Some(b)) => {
                    v.push(a << 4 | b);
                    i += 3;
                }
                (c, ..) => {
                    v.push(c);
                    i += 1;
                }
            }
        }
        Ok(v.into())
    }
    fn cadena(&mut self) -> Res<Arc<[u8]>> {
        self.p += 1;
        let (mut v, mut nivel) = (Vec::new(), 1);
        loop {
            let c = self.ver()?;
            self.p += 1;
            match c {
                b'(' => nivel += 1,
                b')' => {
                    nivel -= 1;
                    if nivel == 0 {
                        return Ok(v.into());
                    }
                }
                b'\\' => {
                    let e = self.ver()?;
                    self.p += 1;
                    match e {
                        b'n' => v.push(10),
                        b'r' => v.push(13),
                        b't' => v.push(9),
                        b'b' => v.push(8),
                        b'f' => v.push(12),
                        b'0'..=b'7' => {
                            let mut x = (e - b'0') as u32;
                            for _ in 0..2 {
                                match self.ver()? {
                                    o @ b'0'..=b'7' => x = x * 8 + (o - b'0') as u32,
                                    _ => break,
                                }
                                self.p += 1;
                            }
                            v.push(x as u8);
                        }
                        13 => {
                            if self.ver()? == 10 {
                                self.p += 1;
                            }
                        }
                        10 => {}
                        o => v.push(o),
                    }
                    continue;
                }
                13 => {
                    // Cualquier fin de línea dentro de una cadena vale como \n.
                    if self.ver()? == 10 {
                        self.p += 1;
                    }
                    v.push(10);
                    continue;
                }
                _ => {}
            }
            v.push(c);
        }
    }
    fn cadena_hex(&mut self) -> Res<Arc<[u8]>> {
        self.p += 1;
        let (mut v, mut alto) = (Vec::new(), None);
        loop {
            let c = self.ver()?;
            self.p += 1;
            match (c, hex(c), alto) {
                (b'>', ..) => {
                    v.extend(alto.map(|a: u8| a << 4));
                    return Ok(v.into());
                }
                (_, Some(h), None) => alto = Some(h),
                (_, Some(h), Some(a)) => {
                    v.push(a << 4 | h);
                    alto = None;
                }
                _ if es_blanco(c) => {}
                _ => return Err(Fallo::Sintaxis),
            }
        }
    }

    /// El objeto que viene. Los flujos salen como diccionario: quien lee objetos indirectos mira si sigue `stream`.
    pub fn objeto(&mut self) -> Res<Obj> {
        self.objeto_en(0)
    }
    fn objeto_en(&mut self, nivel: u32) -> Res<Obj> {
        if nivel > PROFUNDIDAD {
            return Err(Fallo::Sintaxis);
        }
        self.saltar_blancos();
        match self.ver()? {
            b'/' => Ok(Obj::Nombre(self.nombre()?)),
            b'(' => Ok(Obj::Cadena(self.cadena()?)),
            b'[' => {
                self.p += 1;
                let mut v = Vec::new();
                loop {
                    self.saltar_blancos();
                    if self.ver()? == b']' {
                        self.p += 1;
                        return Ok(Obj::Lista(v.into()));
                    }
                    v.push(self.objeto_en(nivel + 1)?);
                }
            }
            b'<' => {
                if self.d.get(self.p + 1).ok_or(Fallo::Falta)? != &b'<' {
                    return Ok(Obj::Cadena(self.cadena_hex()?));
                }
                self.p += 2;
                let mut v = Vec::new();
                loop {
                    self.saltar_blancos();
                    match self.ver()? {
                        b'>' => {
                            if self.d.get(self.p + 1).ok_or(Fallo::Falta)? != &b'>' {
                                return Err(Fallo::Sintaxis);
                            }
                            self.p += 2;
                            return Ok(Obj::Dic(Arc::new(Dic(v))));
                        }
                        b'/' => {
                            let k = self.nombre()?;
                            v.push((k, self.objeto_en(nivel + 1)?));
                        }
                        _ => return Err(Fallo::Sintaxis),
                    }
                }
            }
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                let n = numero(self.palabra()?).ok_or(Fallo::Sintaxis)?;
                if let Obj::Ent(num @ 0..=0xFFFF_FFFF) = n {
                    let antes = self.p;
                    if self.resto_de_referencia()? {
                        return Ok(Obj::Ref(num as u32));
                    }
                    self.p = antes;
                }
                Ok(n)
            }
            _ => match self.palabra()? {
                b"true" => Ok(Obj::Bool(true)),
                b"false" => Ok(Obj::Bool(false)),
                b"null" => Ok(Obj::Nulo),
                _ => Err(Fallo::Sintaxis),
            },
        }
    }
    /// ¿Sigue «generación R»?
    fn resto_de_referencia(&mut self) -> Res<bool> {
        self.saltar_blancos();
        match self.d.get(self.p) {
            None => return if self.completo { Ok(false) } else { Err(Fallo::Falta) },
            Some(c) if !c.is_ascii_digit() => return Ok(false),
            _ => {}
        }
        if !self.palabra()?.iter().all(u8::is_ascii_digit) {
            return Ok(false);
        }
        self.saltar_blancos();
        match self.d.get(self.p) {
            None if !self.completo => Err(Fallo::Falta),
            Some(b'R') => Ok(self.palabra()? == b"R"),
            _ => Ok(false),
        }
    }
}

/// Un número PDF: signo, cifras y punto, sin exponente.
pub fn numero(t: &[u8]) -> Option<Obj> {
    let (neg, c) = match t.first()? {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    // Mantisa entera de hasta 18 cifras y potencia de diez: exacto hasta 2^53 y 10^22, que es lo habitual.
    let (mut m, mut cifras, mut dec, mut punto, mut alguna) = (0u64, 0u32, 0i32, false, false);
    for &b in c {
        match b {
            b'0'..=b'9' => {
                alguna = true;
                if cifras < 18 {
                    m = m * 10 + (b - b'0') as u64;
                    cifras += (m > 0) as u32;
                    dec += punto as i32;
                } else {
                    dec -= !punto as i32;
                }
            }
            b'.' if !punto => punto = true,
            _ => return None,
        }
    }
    if !alguna {
        return None;
    }
    if !punto && dec == 0 {
        return Some(Obj::Ent(if neg { -(m as i64) } else { m as i64 }));
    }
    let v = if m < 1 << 53 && dec.abs() <= 22 {
        const P: [f64; 23] = [
            1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19,
            1e20, 1e21, 1e22,
        ];
        if dec >= 0 { m as f64 / P[dec as usize] } else { m as f64 * P[-dec as usize] }
    } else {
        std::str::from_utf8(c).ok()?.parse().ok()?
    };
    Some(Obj::Real(if neg { -v } else { v }))
}
