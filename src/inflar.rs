//! Deflate (RFC 1951): tablas, cabeceras, núcleo de decodificación y buscador de bloques.
//!
//! El núcleo es genérico en el símbolo de salida. Con `u8` la ventana anterior es conocida. Con `u16` no lo es:
//! los 32 KiB previos a la salida son marcadores (0x8000 + posición) que se arrastran en las copias y se
//! sustituyen cuando se conoce la ventana de verdad.

pub const VENTANA: usize = 32768;
/// Bytes legibles que tiene que haber después de la entrada.
pub const RELLENO: usize = 64;
/// Con la entrada a medias, bytes de verdad que tiene que haber detrás de los que se declaran. Una cabecera
/// dinámica ocupa como mucho 17 + 19*3 + 316*14 bits (563 bytes) y tiene que caber entera.
pub const RESERVA: usize = 640;
/// Símbolos escribibles que tiene que haber después de `lim` (una copia máxima y lo que se pasa la copia ancha).
pub const COLA: usize = 258 + 64;

const TB_LIT: u32 = 11;
const TB_DIS: u32 = 8;
const TB_PRE: u32 = 7;
// Primaria más subtablas. 2342 y 402 son los máximos (programa `enough` de zlib) para 11/15 y 8/15 bits.
const MAX_LIT: usize = 2342;
const MAX_DIS: usize = 402;

// Entrada: bits 0-7, bits que consume (código y extra); 8-12, longitud del código, o bits de la subtabla;
// 16-29, literal, base o comienzo de la subtabla. Banderas en 13-15, 30 y 31. Un literal no usa las banderas de abajo
// ni la longitud: en los bits 8-15 puede llevar otro.
const LITERAL: u32 = 1 << 31;
/// Un literal con otro detrás, en los bits 8-15, si los dos códigos caben juntos en la tabla primaria.
const DOBLE: u32 = 1 << 30;
const RARA: u32 = 1 << 15; // subtabla, fin de bloque o código sin asignar
const SUBTABLA: u32 = 1 << 14;
const FIN: u32 = 1 << 13;

const BASE_LARGO: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const EXTRA_LARGO: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const BASE_DIST: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const EXTRA_DIST: [u8; 30] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const ORDEN_PRE: [u8; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Parada {
    /// Terminó el último bloque del flujo.
    Fin,
    /// No cabe más salida: se puede seguir con un búfer mayor.
    Lleno,
    /// Empieza un bloque en una posición de bit igual o posterior a la meta.
    Bloque,
    /// Se acabó la entrada cargada.
    Entrada,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fase {
    Cabecera,
    Huffman,
    Almacenado,
}

pub trait Simbolo: Copy {
    /// Hay que comprobar que las distancias no se salgan del historial. Con marcadores no hace falta: los
    /// `VENTANA` símbolos anteriores a la salida existen siempre.
    const COMPROBAR: bool;
    fn de(b: u8) -> Self;
}
impl Simbolo for u8 {
    const COMPROBAR: bool = true;
    #[inline(always)]
    fn de(b: u8) -> u8 {
        b
    }
}
impl Simbolo for u16 {
    const COMPROBAR: bool = false;
    #[inline(always)]
    fn de(b: u8) -> u16 {
        b as u16
    }
}

#[derive(Clone)]
pub struct Inflador {
    fase: Fase,
    ultimo: bool,
    resto: u32,
    /// Posición del próximo bit, relativa al comienzo de la entrada que se pasa a `decodificar`.
    pub bit: u64,
    lit: [u32; MAX_LIT],
    dis: [u32; MAX_DIS],
}

#[inline(always)]
unsafe fn cargar64(p: *const u8) -> u64 {
    u64::from_le((p as *const u64).read_unaligned())
}

/// Lector de bits. Tras `recargar` hay al menos 56 disponibles.
#[derive(Clone, Copy)]
struct Bits {
    p: *const u8,
    b: u64,
    n: u32,
}
impl Bits {
    #[inline(always)]
    unsafe fn en(ent: *const u8, bit: u64) -> Bits {
        let mut s = Bits { p: ent.add((bit >> 3) as usize), b: 0, n: 0 };
        s.recargar();
        s.quitar((bit & 7) as u32);
        s
    }
    #[inline(always)]
    unsafe fn recargar(&mut self) {
        self.b |= cargar64(self.p) << self.n;
        self.p = self.p.add(((63 - self.n) >> 3) as usize);
        self.n |= 56;
    }
    #[inline(always)]
    fn quitar(&mut self, k: u32) {
        self.b >>= k & 63;
        self.n = self.n.wrapping_sub(k & 63);
    }
    #[inline(always)]
    fn tomar(&mut self, k: u32) -> u32 {
        let v = (self.b & ((1u64 << k) - 1)) as u32;
        self.quitar(k);
        v
    }
    #[inline(always)]
    unsafe fn posicion(&self, ent: *const u8) -> u64 {
        (self.p.offset_from(ent) as u64) * 8 - self.n as u64
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tipo {
    Literales,
    Distancias,
    Precodigo,
}

fn entrada(tipo: Tipo, s: usize, l: u32) -> u32 {
    let (valor, extra) = match tipo {
        Tipo::Literales => match s {
            0..=255 => return LITERAL | (s as u32) << 16 | l << 8 | l,
            256 => return RARA | FIN | l << 8 | l,
            257..=285 => (BASE_LARGO[s - 257], EXTRA_LARGO[s - 257]),
            _ => return RARA,
        },
        Tipo::Distancias => match s {
            0..=29 => (BASE_DIST[s], EXTRA_DIST[s]),
            _ => return RARA,
        },
        Tipo::Precodigo => (s as u16, 0),
    };
    (valor as u32) << 16 | l << 8 | (l + extra as u32)
}

/// Construye una tabla de dos niveles. Falso si hay más códigos de los que caben.
fn construir(tab: &mut [u32], tb: u32, lens: &[u8], tipo: Tipo) -> bool {
    let mut cuenta = [0u32; 16];
    for &l in lens {
        cuenta[l as usize] += 1;
    }
    cuenta[0] = 0;
    let mut sig = [0u32; 16];
    let (mut codigo, mut kraft) = (0u32, 0u32);
    for l in 1..16 {
        codigo = (codigo + cuenta[l - 1]) << 1;
        sig[l] = codigo;
        kraft += cuenta[l] << (15 - l);
    }
    if kraft > 1 << 15 {
        return false;
    }
    let prim = 1usize << tb;
    if kraft < 1 << 15 {
        tab[..prim].fill(RARA);
    }
    // Símbolos ordenados por código: así las subtablas salen contiguas.
    let mut inicio = [0usize; 17];
    for l in 1..16 {
        inicio[l + 1] = inicio[l] + cuenta[l] as usize;
    }
    let mut orden = [0u16; 320];
    let mut hueco = inicio;
    for (s, &l) in lens.iter().enumerate() {
        if l > 0 {
            orden[hueco[l as usize]] = s as u16;
            hueco[l as usize] += 1;
        }
    }
    let (mut libre, mut prefijo, mut sub, mut sb) = (prim, usize::MAX, 0usize, 0u32);
    for l in 1..16u32 {
        let mut c = sig[l as usize];
        for i in inicio[l as usize]..inicio[l as usize + 1] {
            let s = orden[i] as usize;
            let rev = (c.reverse_bits() >> (32 - l)) as usize;
            c += 1;
            if l <= tb {
                let e = entrada(tipo, s, l);
                let mut j = rev;
                while j < prim {
                    tab[j] = e;
                    j += 1 << l;
                }
                continue;
            }
            let p = rev & (prim - 1);
            if p != prefijo {
                // Tamaño de la subtabla: hasta que los códigos que quedan la llenen.
                prefijo = p;
                sb = l - tb;
                let mut falta = (1i32 << sb) - (inicio[l as usize + 1] - i) as i32;
                while falta > 0 && tb + sb < 15 {
                    sb += 1;
                    falta = (falta << 1) - cuenta[(tb + sb) as usize] as i32;
                }
                sub = libre;
                libre += 1 << sb;
                if libre > tab.len() {
                    return false;
                }
                tab[sub..libre].fill(RARA);
                tab[p] = RARA | SUBTABLA | (sub as u32) << 16 | sb << 8 | tb;
            }
            let e = entrada(tipo, s, l - tb);
            let mut j = rev >> tb;
            while j < 1 << sb {
                tab[sub + j] = e;
                j += 1 << (l - tb);
            }
        }
    }
    if tipo == Tipo::Literales {
        // Con los bits que deja libres un literal corto, el siguiente símbolo a veces está entero: si es otro literal,
        // salen los dos de una vez. Hacia atrás, para que `j >> l1`, que es menor, aún no esté cambiada.
        for j in (0..prim).rev() {
            let e = tab[j];
            if e & LITERAL != 0 {
                let l1 = e & 0xFF;
                let f = tab[j >> l1];
                if f & LITERAL != 0 && l1 + (f & 0xFF) <= tb {
                    tab[j] = LITERAL | DOBLE | (e & 0xFF_0000) | (f >> 16 & 0xFF) << 8 | (l1 + (f & 0xFF));
                }
            }
        }
    }
    true
}

impl Default for Inflador {
    fn default() -> Self {
        Inflador::en(0)
    }
}

impl Inflador {
    /// Un decodificador colocado en el comienzo de un bloque.
    pub fn en(bit: u64) -> Inflador {
        Inflador { fase: Fase::Cabecera, ultimo: false, resto: 0, bit, lit: [0; MAX_LIT], dis: [0; MAX_DIS] }
    }

    pub fn reiniciar(&mut self, bit: u64) {
        self.fase = Fase::Cabecera;
        self.ultimo = false;
        self.bit = bit;
    }

    unsafe fn leer_cabecera(&mut self, z: &mut Bits, fin: *const u8) -> bool {
        z.recargar();
        self.ultimo = z.tomar(1) == 1;
        match z.tomar(2) {
            0 => {
                z.quitar(z.n & 7);
                z.p = z.p.sub((z.n >> 3) as usize);
                z.b = 0;
                z.n = 0;
                if z.p.add(4) > fin {
                    return false;
                }
                let v = (z.p as *const u32).read_unaligned().to_le();
                z.p = z.p.add(4);
                self.resto = v & 0xFFFF;
                self.fase = Fase::Almacenado;
                (v >> 16) ^ 0xFFFF == self.resto
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                self.fase = Fase::Huffman;
                construir(&mut self.lit, TB_LIT, &l, Tipo::Literales)
                    && construir(&mut self.dis, TB_DIS, &[5; 32], Tipo::Distancias)
            }
            2 => {
                let (nlit, ndis) = (z.tomar(5) as usize + 257, z.tomar(5) as usize + 1);
                let npre = z.tomar(4) as usize + 4;
                if nlit > 286 || ndis > 30 {
                    return false;
                }
                let mut pl = [0u8; 19];
                for &o in &ORDEN_PRE[..npre] {
                    if z.n < 3 {
                        z.recargar();
                    }
                    pl[o as usize] = z.tomar(3) as u8;
                }
                let mut pre = [0u32; 1 << TB_PRE];
                if !construir(&mut pre, TB_PRE, &pl, Tipo::Precodigo) {
                    return false;
                }
                let mut lens = [0u8; 286 + 30 + 138];
                let (mut i, total) = (0, nlit + ndis);
                while i < total {
                    if z.p > fin.add(8) {
                        return false;
                    }
                    z.recargar();
                    let e = pre[(z.b & ((1 << TB_PRE) - 1)) as usize];
                    if e & RARA != 0 {
                        return false;
                    }
                    z.quitar(e & 0xFF);
                    let s = e >> 16;
                    let (v, rep) = match s {
                        0..=15 => {
                            lens[i] = s as u8;
                            i += 1;
                            continue;
                        }
                        16 if i == 0 => return false,
                        16 => (lens[i - 1], 3 + z.tomar(2)),
                        17 => (0, 3 + z.tomar(3)),
                        _ => (0, 11 + z.tomar(7)),
                    };
                    lens[i..i + rep as usize].fill(v);
                    i += rep as usize;
                }
                self.fase = Fase::Huffman;
                i == total
                    && lens[256] != 0
                    && construir(&mut self.lit, TB_LIT, &lens[..nlit], Tipo::Literales)
                    && construir(&mut self.dis, TB_DIS, &lens[nlit..total], Tipo::Distancias)
            }
            _ => false,
        }
    }

    /// Decodifica desde `self.bit` hasta que algo lo detenga, siempre entre dos símbolos.
    ///
    /// # Safety
    /// `ent` tiene `n + reserva` bytes más `RELLENO` legibles; `out..lim` es escribible, con `COLA` símbolos más detrás;
    /// `base..out` es historial ya escrito.
    pub unsafe fn decodificar<S: Simbolo>(
        &mut self, ent: *const u8, n: usize, reserva: usize, out: &mut *mut S, lim: *mut S, base: *const S, meta: u64,
    ) -> Parada {
        let fin = ent.add(n);
        let mut z = if self.fase == Fase::Almacenado {
            Bits { p: ent.add((self.bit >> 3) as usize), b: 0, n: 0 }
        } else {
            Bits::en(ent, self.bit)
        };
        let mut o = *out;
        let r = loop {
            match self.fase {
                Fase::Cabecera => {
                    if self.ultimo {
                        break Parada::Fin;
                    }
                    let pos = z.posicion(ent);
                    if pos >= meta {
                        break Parada::Bloque;
                    }
                    if pos >= n as u64 * 8 {
                        break Parada::Entrada;
                    }
                    if !self.leer_cabecera(&mut z, fin.add(reserva)) {
                        break Parada::Error;
                    }
                }
                Fase::Almacenado => {
                    let hay = fin.offset_from(z.p).max(0) as usize;
                    let cabe = lim.offset_from(o).max(0) as usize;
                    let k = (self.resto as usize).min(hay).min(cabe);
                    for i in 0..k {
                        o.add(i).write(S::de(*z.p.add(i)));
                    }
                    o = o.add(k);
                    z.p = z.p.add(k);
                    self.resto -= k as u32;
                    if self.resto == 0 {
                        self.fase = Fase::Cabecera;
                    } else {
                        break if cabe == k { Parada::Lleno } else { Parada::Entrada };
                    }
                }
                Fase::Huffman => match nucleo(&self.lit, &self.dis, &mut z, fin, &mut o, lim, base) {
                    None => self.fase = Fase::Cabecera,
                    Some(p) => break p,
                },
            }
        };
        *out = o;
        self.bit = z.posicion(ent);
        r
    }
}

/// Escribe el literal de una entrada de la tabla primaria, o los dos si es doble, y dice dónde sigue. Siempre escribe
/// dos: si solo hay uno, el segundo se pisa luego.
#[inline(always)]
unsafe fn literales<S: Simbolo>(o: *mut S, e: u32) -> *mut S {
    o.write(S::de((e >> 16) as u8));
    o.add(1).write(S::de((e >> 8) as u8));
    o.add(1 + (e >> 30 & 1) as usize)
}

/// Copia de `d - dist` a `d..fin`, de 16 bytes en 16, si `dist` es al menos `ancho` símbolos, que son 16 bytes. Escribe
/// hasta 32 bytes más allá de `fin`. Casi todas caben en dos copias, y se hacen siempre: así no hay que preguntar
/// después de la primera, que es lo que más se equivoca.
#[inline(always)]
unsafe fn copia<S>(mut d: *mut S, dist: usize, fin: *mut S, ancho: usize) {
    let mut a = d.sub(dist);
    loop {
        (d as *mut u128).write_unaligned((a as *const u128).read_unaligned());
        (d.add(ancho) as *mut u128).write_unaligned((a.add(ancho) as *const u128).read_unaligned());
        d = d.add(2 * ancho);
        if d >= fin {
            break;
        }
        a = a.add(2 * ancho);
    }
}

/// Copia de una distancia corta, donde origen y destino se pisan.
#[inline(always)]
unsafe fn copia_corta<S: Simbolo>(mut d: *mut S, dist: usize, fin: *mut S) {
    if dist == 1 {
        let v = *d.sub(1);
        while d < fin {
            d.write(v);
            d = d.add(1);
        }
        return;
    }
    while d < fin {
        d.write(*d.sub(dist));
        d.add(1).write(*d.add(1).sub(dist));
        d = d.add(2);
    }
}

/// Los símbolos de un bloque Huffman. `None` al terminar el bloque.
#[inline(always)]
unsafe fn nucleo<S: Simbolo>(
    lit: &[u32; MAX_LIT], dis: &[u32; MAX_DIS], zz: &mut Bits, fin: *const u8, out: &mut *mut S, lim: *mut S,
    base: *const S,
) -> Option<Parada> {
    let (lit, dis) = (lit.as_ptr(), dis.as_ptr());
    let ancho = 16 / std::mem::size_of::<S>();
    let mut z = *zz;
    let mut o = *out;
    let r = 'todo: loop {
        if o >= lim {
            break Some(Parada::Lleno);
        }
        if z.p > fin.add(8) {
            break Some(Parada::Entrada);
        }
        z.recargar();
        let mut e = *lit.add((z.b & ((1 << TB_LIT) - 1)) as usize);
        if e & LITERAL != 0 {
            o = literales(o, e);
            z.quitar(e & 0xFF);
            e = *lit.add((z.b & ((1 << TB_LIT) - 1)) as usize);
            if e & LITERAL != 0 {
                o = literales(o, e);
                z.quitar(e & 0xFF);
                continue;
            }
        }
        if e & RARA != 0 {
            if e & SUBTABLA != 0 {
                z.quitar(TB_LIT);
                e = *lit.add((e >> 16) as usize + (z.b & ((1 << (e >> 8 & 31)) - 1)) as usize);
                if e & LITERAL != 0 {
                    o.write(S::de((e >> 16) as u8));
                    o = o.add(1);
                    z.quitar(e & 0xFF);
                    continue;
                }
            }
            if e & RARA != 0 {
                if e & FIN == 0 {
                    break Some(Parada::Error);
                }
                z.quitar(e & 0xFF);
                break None;
            }
        }
        let t = e & 0xFF;
        let largo = (e >> 16) as usize + ((z.b & ((1 << t) - 1)) >> (e >> 8 & 31)) as usize;
        z.quitar(t);
        z.recargar();
        let mut d = *dis.add((z.b & ((1 << TB_DIS) - 1)) as usize);
        if d & RARA != 0 {
            if d & SUBTABLA == 0 {
                break Some(Parada::Error);
            }
            z.quitar(TB_DIS);
            d = *dis.add((d >> 16) as usize + (z.b & ((1 << (d >> 8 & 31)) - 1)) as usize);
            if d & RARA != 0 {
                break Some(Parada::Error);
            }
        }
        let t = d & 0xFF;
        let dist = (d >> 16) as usize + ((z.b & ((1 << t) - 1)) >> (d >> 8 & 31)) as usize;
        z.quitar(t);
        if dist > o.offset_from(base) as usize {
            break 'todo Some(Parada::Error);
        }
        let f = o.add(largo);
        if dist >= ancho {
            copia(o, dist, f, ancho);
        } else {
            copia_corta(o, dist, f);
        }
        o = f;
    };
    *zz = z;
    *out = o;
    r
}

/// Un símbolo, o un literal y lo que le sigue, por el camino rápido: sin comprobar límites. Devuelve `true`, sin
/// haber consumido nada, si toca algo que no es rutina (fin de bloque o datos inválidos).
#[inline(always)]
unsafe fn paso<S: Simbolo>(z: &mut Bits, out: &mut *mut S, base: *const S, lit: *const u32, dis: *const u32) -> bool {
    let ancho = 16 / std::mem::size_of::<S>();
    let o = *out;
    z.recargar();
    let mut e = *lit.add((z.b & ((1 << TB_LIT) - 1)) as usize);
    if e & LITERAL != 0 {
        *out = literales(o, e);
        z.quitar(e & 0xFF);
        return false;
    }
    let mut y = *z;
    if e & RARA != 0 {
        if e & SUBTABLA == 0 {
            return true;
        }
        y.quitar(TB_LIT);
        e = *lit.add((e >> 16) as usize + (y.b & ((1 << (e >> 8 & 31)) - 1)) as usize);
        if e & RARA != 0 {
            return true;
        }
        if e & LITERAL != 0 {
            o.write(S::de((e >> 16) as u8));
            *out = o.add(1);
            y.quitar(e & 0xFF);
            *z = y;
            return false;
        }
    }
    let t = e & 0xFF;
    let largo = (e >> 16) as usize + ((y.b & ((1 << t) - 1)) >> (e >> 8 & 31)) as usize;
    y.quitar(t);
    // Quedan al menos 56 - 20 = 36 bits y una distancia gasta 28 como mucho: no hace falta recargar.
    let mut d = *dis.add((y.b & ((1 << TB_DIS) - 1)) as usize);
    if d & RARA != 0 {
        if d & SUBTABLA == 0 {
            return true;
        }
        y.quitar(TB_DIS);
        d = *dis.add((d >> 16) as usize + (y.b & ((1 << (d >> 8 & 31)) - 1)) as usize);
        if d & RARA != 0 {
            return true;
        }
    }
    let t = d & 0xFF;
    let dist = (d >> 16) as usize + ((y.b & ((1 << t) - 1)) >> (d >> 8 & 31)) as usize;
    y.quitar(t);
    if S::COMPROBAR && dist > o.offset_from(base) as usize {
        return true;
    }
    *z = y;
    let f = o.add(largo);
    if dist >= ancho {
        copia(o, dist, f, ancho);
    } else {
        copia_corta(o, dist, f);
    }
    *out = f;
    false
}

/// Lo que necesita el camino rápido de un flujo.
pub struct Carril<'a, S> {
    pub z: &'a mut Inflador,
    pub ent: *const u8,
    pub n: usize,
    pub base: *const S,
    pub out: *mut S,
    pub lim: *mut S,
}
impl<S: Simbolo> Carril<'_, S> {
    /// Cuántos pasos seguidos se pueden dar sin mirar los límites.
    unsafe fn holgura(&self, z: &Bits) -> usize {
        // Un paso gasta 48 bits como mucho y escribe 258 símbolos.
        let ent = self.ent.add(self.n).offset_from(z.p).max(0) as usize / 6;
        let sal = self.lim.offset_from(self.out).max(0) as usize / 258;
        ent.min(sal)
    }
}

/// Avanza dos flujos a la vez en el mismo hilo hasta que alguno necesite el camino normal. Cada símbolo depende
/// del anterior, y un núcleo ancho se pasa casi todo el tiempo esperando: con dos cadenas independientes
/// entrelazadas aprovecha esos huecos. Devuelve cuáles tienen que pasar por el camino normal: 1 el primero, 2 el
/// segundo; el otro se queda a medias, listo para seguir.
///
/// # Safety
/// Lo mismo que `Inflador::decodificar`, para cada carril.
pub unsafe fn decodificar_dos<S: Simbolo>(a: &mut Carril<S>, b: &mut Carril<S>) -> u8 {
    if a.z.fase != Fase::Huffman || b.z.fase != Fase::Huffman {
        return (a.z.fase != Fase::Huffman) as u8 | ((b.z.fase != Fase::Huffman) as u8) << 1;
    }
    let (mut za, mut zb) = (Bits::en(a.ent, a.z.bit), Bits::en(b.ent, b.z.bit));
    let (la, da, lb, db) = (a.z.lit.as_ptr(), a.z.dis.as_ptr(), b.z.lit.as_ptr(), b.z.dis.as_ptr());
    let cuales = 'fuera: loop {
        let (ka, kb) = (a.holgura(&za), b.holgura(&zb));
        if ka.min(kb) < 16 {
            break (ka < 16) as u8 | ((kb < 16) as u8) << 1;
        }
        let (mut oa, mut ob) = (a.out, b.out);
        for _ in 0..ka.min(kb) {
            let cual = if paso(&mut za, &mut oa, a.base, la, da) {
                1
            } else if paso(&mut zb, &mut ob, b.base, lb, db) {
                2
            } else {
                continue;
            };
            a.out = oa;
            b.out = ob;
            break 'fuera cual;
        }
        a.out = oa;
        b.out = ob;
    };
    a.z.bit = za.posicion(a.ent);
    b.z.bit = zb.posicion(b.ent);
    cuales
}

/// Lo mismo con un solo flujo.
///
/// # Safety
/// Lo mismo que `Inflador::decodificar`.
pub unsafe fn decodificar_uno<S: Simbolo>(a: &mut Carril<S>) {
    if a.z.fase != Fase::Huffman {
        return;
    }
    let mut za = Bits::en(a.ent, a.z.bit);
    let (la, da) = (a.z.lit.as_ptr(), a.z.dis.as_ptr());
    'fuera: loop {
        let k = a.holgura(&za);
        if k < 16 {
            break;
        }
        let mut oa = a.out;
        for _ in 0..k {
            if paso(&mut za, &mut oa, a.base, la, da) {
                a.out = oa;
                break 'fuera;
            }
        }
        a.out = oa;
    }
    a.z.bit = za.posicion(a.ent);
}

/// Decodifica todo lo que se pueda: cada bloque por el camino rápido y lo que no es rutina por el normal.
///
/// # Safety
/// Lo mismo que `Inflador::decodificar`, con `c.n` como `n`.
pub unsafe fn decodificar_bloques<S: Simbolo>(c: &mut Carril<S>, reserva: usize, meta: u64) -> Parada {
    loop {
        // Si el bloque no se puede abrir, que el camino normal diga por qué: con otra meta se quedaría parado.
        let mut hasta = meta;
        if c.z.abrir_bloque(c.ent, c.n, reserva, meta) {
            decodificar_uno(c);
            hasta = c.z.bit.min(meta);
        }
        let p = c.z.decodificar(c.ent, c.n, reserva, &mut c.out, c.lim, c.base, hasta);
        if p != Parada::Bloque || c.z.bit >= meta {
            return p;
        }
    }
}

/// ¿Empieza por una cabecera zlib sin diccionario?
pub fn cabecera_zlib(e: &[u8]) -> bool {
    e.len() >= 2 && e[0] & 15 == 8 && u16::from_be_bytes([e[0], e[1]]) % 31 == 0 && e[1] & 32 == 0
}

/// Descomprime de una vez un flujo zlib que ya está en memoria. `ent` acaba en `RELLENO` bytes de sobra.
/// `None` si está corrupto o si pasa de `max` bytes. No comprueba el Adler-32.
pub fn inflar_zlib(ent: &[u8], z: &mut Inflador, max: usize) -> Option<Vec<u8>> {
    let mut sal = Vec::new();
    inflar_zlib_en(ent, z, max, &mut sal).then_some(sal)
}

/// Igual, sobre un búfer que se reutiliza. Falso si falla.
pub fn inflar_zlib_en(ent: &[u8], z: &mut Inflador, max: usize, sal: &mut Vec<u8>) -> bool {
    sal.clear();
    let Some(n) = ent.len().checked_sub(RELLENO) else { return false };
    if !cabecera_zlib(&ent[..n]) {
        return false;
    }
    sal.reserve((n * 4).clamp(1024, max.max(1024)) + COLA);
    z.reiniciar(16);
    loop {
        let parada = unsafe {
            let base = sal.as_mut_ptr();
            let lim = base.add(sal.capacity() - COLA);
            let mut c = Carril { z, ent: ent.as_ptr(), n, base, out: base.add(sal.len()), lim };
            let p = decodificar_bloques(&mut c, 0, u64::MAX);
            let hecho = c.out.offset_from(base) as usize;
            sal.set_len(hecho);
            p
        };
        if sal.len() > max {
            return false;
        }
        match parada {
            Parada::Fin => return true,
            Parada::Lleno => {
                let mas = sal.capacity().min(max + 1 + COLA).max(COLA * 2);
                sal.reserve_exact(mas);
            }
            _ => return false,
        }
    }
}

impl Inflador {
    /// Deja pasar la cabecera de bloque, si toca, para entrar en el camino rápido.
    ///
    /// # Safety
    /// `ent` tiene `n + reserva` bytes más `RELLENO` legibles.
    pub unsafe fn abrir_bloque(&mut self, ent: *const u8, n: usize, reserva: usize, meta: u64) -> bool {
        if self.fase == Fase::Cabecera && !self.ultimo && self.bit < meta && self.bit < n as u64 * 8 {
            let antes = self.bit;
            let mut z = Bits::en(ent, self.bit);
            if self.leer_cabecera(&mut z, ent.add(n + reserva)) {
                self.bit = z.posicion(ent);
            } else {
                // Que el fallo lo dé el camino normal.
                self.reiniciar(antes);
                return false;
            }
        }
        self.fase == Fase::Huffman
    }
}

// ------------------------------------------------------------------------------------------ buscador de bloques

/// Suma de Kraft, en 128-avos, de cuatro longitudes de 3 bits.
static KRAFT: [u16; 4096] = {
    let peso = [0u16, 64, 32, 16, 8, 4, 2, 1];
    let mut t = [0u16; 4096];
    let mut i = 0;
    while i < 4096 {
        t[i] = peso[i & 7] + peso[i >> 3 & 7] + peso[i >> 6 & 7] + peso[i >> 9];
        i += 1;
    }
    t
};

/// Primera posición de bit en `desde..hasta` donde puede empezar un bloque dinámico que no sea el último.
/// Puede equivocarse: quien la use tiene que comprobar que el bloque anterior acaba ahí.
pub fn buscar_bloque(ent: &[u8], desde: u64, hasta: u64) -> Option<u64> {
    let tope = ent.len() as u64;
    let mut prueba = Inflador::en(0);
    let mut byte = desde >> 3;
    while byte * 8 < hasta && byte + 400 < tope {
        let p = unsafe { ent.as_ptr().add(byte as usize) };
        let x = unsafe { u128::from_le((p as *const u128).read_unaligned()) };
        let b = |k: u32| (x >> k) as u64;
        // BFINAL = 0, BTYPE = 2, HLIT < 30 y HDIST < 30, en 64 posiciones a la vez.
        let mut c = !b(0) & !b(1) & b(2) & !(b(4) & b(5) & b(6) & b(7)) & !(b(9) & b(10) & b(11) & b(12));
        while c != 0 {
            let k = c.trailing_zeros();
            c &= c - 1;
            let bit = byte * 8 + k as u64;
            let q = unsafe { ent.as_ptr().add((bit >> 3) as usize) };
            let w = unsafe { u128::from_le((q as *const u128).read_unaligned()) } >> (bit & 7);
            let npre = (w >> 13) as u32 & 15;
            let v = (w >> 17) as u64 & ((1u64 << (3 * (npre + 4))) - 1);
            let suma = KRAFT[v as usize & 4095] + KRAFT[(v >> 12) as usize & 4095] + KRAFT[(v >> 24) as usize & 4095]
                + KRAFT[(v >> 36) as usize & 4095] + KRAFT[(v >> 48) as usize & 4095];
            if suma == 128 && bit >= desde && bit < hasta && prueba.cabecera_completa(ent, bit) {
                return Some(bit);
            }
        }
        byte += 8;
    }
    None
}

impl Inflador {
    /// ¿Hay en `bit` una cabecera dinámica con códigos completos, como los que emiten los compresores?
    fn cabecera_completa(&mut self, ent: &[u8], bit: u64) -> bool {
        unsafe {
            let mut z = Bits::en(ent.as_ptr(), bit);
            z.quitar(3);
            let (nlit, ndis) = (z.tomar(5) as usize + 257, z.tomar(5) as usize + 1);
            let npre = z.tomar(4) as usize + 4;
            let mut pl = [0u8; 19];
            for &o in &ORDEN_PRE[..npre] {
                if z.n < 3 {
                    z.recargar();
                }
                pl[o as usize] = z.tomar(3) as u8;
            }
            let mut pre = [0u32; 1 << TB_PRE];
            if !construir(&mut pre, TB_PRE, &pl, Tipo::Precodigo) {
                return false;
            }
            let (mut kl, mut kd, mut nd) = (0u32, 0u32, 0u32);
            let (mut i, mut previo, mut hay_fin) = (0usize, 0u32, false);
            while i < nlit + ndis {
                z.recargar();
                let e = pre[(z.b & ((1 << TB_PRE) - 1)) as usize];
                z.quitar(e & 0xFF);
                let s = e >> 16;
                let (v, rep) = match s {
                    0..=15 => (s, 1),
                    16 if i == 0 => return false,
                    16 => (previo, 3 + z.tomar(2)),
                    17 => (0, 3 + z.tomar(3)),
                    _ => (0, 11 + z.tomar(7)),
                };
                previo = v;
                if v == 0 {
                    i += rep as usize;
                    continue;
                }
                for _ in 0..rep {
                    hay_fin |= i == 256;
                    if i < nlit {
                        kl += 32768 >> v;
                    } else {
                        kd += 32768 >> v;
                        nd += 1;
                    }
                    i += 1;
                }
                if kl > 32768 || kd > 32768 {
                    return false;
                }
            }
            i == nlit + ndis && hay_fin && kl == 32768 && (kd == 32768 || nd <= 1)
        }
    }
}
