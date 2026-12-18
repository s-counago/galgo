//! Compilador de las calculadoras PostScript (funciones de tipo 4).
//!
//! El programa se ejecuta con símbolos en vez de números, y lo que queda en la pila es un grafo de expresiones sin
//! repeticiones: lo que se escribe distinto pero calcula lo mismo, con los mismos redondeos, acaba siendo el mismo nodo.
//!
//! El lenguaje no tiene bucles, así que los programas largos los llevan desenrollados. Se corta detrás de cada
//! condicional de fuera, y los cortes seguidos que transforman la pila igual se convierten otra vez en un bucle.
//!
//! Se evalúa por carriles: cada instrucción, para muchos puntos a la vez. En un bucle, el punto que acaba deja su sitio
//! al siguiente, aunque sea de otro lote. Acaba al dar todas las vueltas, al fallar la condición (entonces ya no
//! cambiaría nada) o antes: si su estado se repite exactamente, las vueltas que quedan se calculan de golpe. Si después
//! del bucle nadie mira ese estado, basta con que se vea que se acerca a un ciclo. Los contadores (lo que solo se suma
//! enteros, aunque sea a veces, sin que nadie lo lea) no son parte del estado: en un ciclo avanzan lo mismo en cada
//! periodo. Los que avanzan en todas las vueltas no se calculan vuelta a vuelta: salen de las vueltas dadas.
use crate::documento::{error, Res};
use crate::objeto::es_blanco;
use std::collections::HashMap;

/// Puntos que se calculan a la vez.
const CARRILES: usize = 64;
/// Cada cuántas vueltas se mira si un punto ha entrado en un ciclo.
const MIRAR: u64 = 16;
/// Cuánto, relativo a su tamaño, le puede quedar por moverse al estado de un punto que se acerca a un ciclo para darlo
/// por dentro de él. Solo si después nadie mira el estado: entonces solo importa que la condición ya no falle, y los
/// contadores, que son exactos.
const CERCA: f64 = 1e-9;
const MAX_PILA: usize = 100;
const MAX_NODOS: usize = 1 << 22;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Op {
    /// Constante: los bits van en `a` y `b`.
    K,
    /// Posición `a` de la pila, desde el fondo. `b` es 1 si es un booleano.
    Ent,
    Add,
    Sub,
    Mul,
    Div,
    Idiv,
    Mod,
    Neg,
    Abs,
    Techo,
    Suelo,
    Redondo,
    Trunca,
    Raiz,
    Sen,
    Cos,
    Atan,
    Exp,
    Ln,
    Log,
    Menor,
    MenorIgual,
    Igual,
    Distinto,
    Y,
    O,
    Oex,
    No,
    YBits,
    OBits,
    OexBits,
    NoBits,
    Desplaza,
    /// Si `a`, `b`; si no, `c`.
    Si,
    Copia,
}
use Op::*;

/// Los booleanos son 1 y 0.
#[inline(always)]
fn calcular(op: Op, a: f64, b: f64, c: f64) -> f64 {
    let s = |v: bool| if v { 1.0 } else { 0.0 };
    const GRADO: f64 = std::f64::consts::PI / 180.0;
    match op {
        K | Ent | Copia => a,
        Add => a + b,
        Sub => a - b,
        Mul => a * b,
        Div => a / b,
        Idiv => (a / b).trunc(),
        Mod => a % b,
        Neg => -a,
        Abs => a.abs(),
        Techo => a.ceil(),
        Suelo => a.floor(),
        Redondo => (a + 0.5).floor(),
        Trunca => a.trunc(),
        Raiz => a.sqrt(),
        Sen => seno(a, false),
        Cos => seno(a, true),
        Atan => {
            let g = a.atan2(b) / GRADO;
            if g < 0.0 { g + 360.0 } else { g }
        }
        Exp => a.powf(b),
        Ln => a.ln(),
        Log => a.log10(),
        Menor => s(a < b),
        MenorIgual => s(a <= b),
        Igual => s(a == b),
        Distinto => s(a != b),
        Y => a * b,
        O => a.max(b),
        Oex => s(a != b),
        No => 1.0 - a,
        YBits => (a as i32 & b as i32) as f64,
        OBits => (a as i32 | b as i32) as f64,
        OexBits => (a as i32 ^ b as i32) as f64,
        NoBits => !(a as i32) as f64,
        Desplaza => {
            let (a, b) = (a as i32, b as i32);
            (if b >= 0 { a.checked_shl(b as u32) } else { (a as u32).checked_shr(b.unsigned_abs()).map(|v| v as i32) }).unwrap_or(0) as f64
        }
        Si => if a != 0.0 { b } else { c },
    }
}
/// Seno, o coseno, de `x` grados.
fn seno(x: f64, coseno: bool) -> f64 {
    match x.abs() < GRANDE {
        true => seno_corto(x, coseno),
        false if x.is_finite() => seno_corto(x % 360.0, coseno), // exacto
        false => f64::NAN,
    }
}
/// Desde aquí, el seno va aparte.
const GRANDE: f64 = 1e15;
/// Seno, o coseno, de `x` grados, si |x| < `GRANDE`. Sin ramas, para que se calcule en varios carriles a la vez.
///
/// Las vueltas y los cuadrantes se quitan en grados, sin redondeos, y queda un ángulo de ±45° para los polinomios de
/// fdlibm (`__kernel_sin` y `__kernel_cos`).
#[inline(always)]
fn seno_corto(x: f64, coseno: bool) -> f64 {
    const GRADO: f64 = std::f64::consts::PI / 180.0;
    // Sumarlo y restarlo redondea a un entero.
    const M: f64 = 6755399441055744.0;
    const S: [f64; 6] = [-1.66666666666666324348e-01, 8.33333333332248946124e-03, -1.98412698298579493134e-04,
        2.75573137070700676789e-06, -2.50507602534068634195e-08, 1.58969099521155010221e-10];
    const C: [f64; 6] = [4.16666666666666019037e-02, -1.38888888888741095749e-03, 2.48015872894767294178e-05,
        -2.75573143513906633035e-07, 2.08757232129817482790e-09, -1.13596475577881948265e-11];
    let x = if x.abs() < GRANDE { x } else { 0.0 };
    let r = x - ((x * (1.0 / 360.0) + M) - M) * 360.0;
    let q = (r * (1.0 / 90.0) + M) - M;
    let t = (r - q * 90.0) * GRADO;
    let q = if coseno { q + 1.0 } else { q };
    let z = t * t;
    let s = t + t * z * (S[0] + z * (S[1] + z * (S[2] + z * (S[3] + z * (S[4] + z * S[5])))));
    let c = 1.0 - (0.5 * z - z * z * (C[0] + z * (C[1] + z * (C[2] + z * (C[3] + z * (C[4] + z * C[5]))))));
    let v = if q.abs() == 1.0 || q.abs() == 3.0 { c } else { s };
    if q == 2.0 || q == 3.0 || q == -1.0 || q == -2.0 { -v } else { v }
}
fn operandos(op: Op) -> usize {
    match op {
        K | Ent => 0,
        Neg | Abs | Techo | Suelo | Redondo | Trunca | Raiz | Sen | Cos | Ln | Log | No | NoBits | Copia => 1,
        Si => 3,
        _ => 2,
    }
}
fn es_logico(op: Op) -> bool {
    matches!(op, Menor | MenorIgual | Igual | Distinto | Y | O | Oex | No)
}

// ------------------------------------------------------------------------------------------- grafo

type Id = u32;
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Nodo {
    op: Op,
    a: Id,
    b: Id,
    c: Id,
}
#[derive(Default)]
struct Grafo {
    /// Los operandos de un nodo siempre van antes que él.
    v: Vec<Nodo>,
    logico: Vec<bool>,
    ya: HashMap<Nodo, Id>,
}
impl Grafo {
    fn meter(&mut self, n: Nodo, logico: bool) -> Id {
        if let Some(&i) = self.ya.get(&n) {
            return i;
        }
        self.v.push(n);
        self.logico.push(logico);
        self.ya.insert(n, self.v.len() as Id - 1);
        self.v.len() as Id - 1
    }
    fn k(&mut self, v: f64) -> Id {
        let b = v.to_bits();
        self.meter(Nodo { op: K, a: b as u32, b: (b >> 32) as u32, c: 0 }, false)
    }
    fn logica(&mut self, v: bool) -> Id {
        self.meter(Nodo { op: K, a: 0, b: if v { (1f64.to_bits() >> 32) as u32 } else { 0 }, c: 1 }, true)
    }
    fn ent(&mut self, i: usize, logico: bool) -> Id {
        self.meter(Nodo { op: Ent, a: i as Id, b: logico as Id, c: 0 }, logico)
    }
    fn valor(&self, i: Id) -> Option<f64> {
        let n = self.v[i as usize];
        (n.op == K).then(|| f64::from_bits(n.a as u64 | (n.b as u64) << 32))
    }
    /// El nodo con esa operación, escrito siempre de la misma forma. Nada de esto cambia un redondeo.
    fn op(&mut self, op: Op, a: Id, b: Id, c: Id) -> Id {
        let (na, nb) = (self.v[a as usize], self.v[b as usize]);
        match op {
            Neg if na.op == Neg => return na.a,
            Add if nb.op == Neg => return self.op(Sub, a, nb.a, 0),
            Add if na.op == Neg => return self.op(Sub, b, na.a, 0),
            Sub if nb.op == Neg => return self.op(Add, a, nb.a, 0),
            Si if b == c => return b,
            _ => {}
        }
        let (a, b) = if matches!(op, Add | Mul | Igual | Distinto | Y | O | Oex | YBits | OBits | OexBits) && a > b { (b, a) } else { (a, b) };
        let n = operandos(op);
        let v = [a, b, c].map(|i| self.valor(i));
        if v[..n].iter().all(|v| v.is_some()) {
            let r = calcular(op, v[0].unwrap(), v[1].unwrap_or(0.0), v[2].unwrap_or(0.0));
            return if es_logico(op) { self.logica(r != 0.0) } else { self.k(r) };
        }
        if let (Si, Some(v)) = (op, v[0]) {
            return if v != 0.0 { b } else { c };
        }
        let logico = es_logico(op) || op == Si && self.logico[b as usize];
        self.meter(Nodo { op, a, b: if n > 1 { b } else { 0 }, c: if n > 2 { c } else { 0 } }, logico)
    }
    /// Los nodos de los que dependen `sal`, en orden.
    fn alcance(&self, sal: &[Id]) -> Vec<Id> {
        let mut visto = std::collections::HashSet::new();
        let mut v = Vec::new();
        let mut pila = sal.to_vec();
        while let Some(i) = pila.pop() {
            if visto.insert(i) {
                v.push(i);
                let n = self.v[i as usize];
                pila.extend(&[n.a, n.b, n.c][..operandos(n.op)]);
            }
        }
        v.sort_unstable();
        v
    }
    /// `sal` cuando la pila de entrada es `ent`.
    fn componer(&mut self, ent: &[Id], sal: &[Id]) -> Vec<Id> {
        let mut nuevo = HashMap::new();
        for i in self.alcance(sal) {
            let n = self.v[i as usize];
            let j = match (n.op, operandos(n.op)) {
                (Ent, _) => ent[n.a as usize],
                (_, 0) => i,
                (op, k) => {
                    let en = |x: Id, i: usize| if i < k { nuevo[&x] } else { 0 };
                    self.op(op, en(n.a, 0), en(n.b, 1), en(n.c, 2))
                }
            };
            nuevo.insert(i, j);
        }
        sal.iter().map(|i| nuevo[i]).collect()
    }
    fn depende(&self, sal: &[Id], de: Id) -> bool {
        self.alcance(sal).binary_search(&de).is_ok()
    }
}

// ------------------------------------------------------------------------------ ejecución simbólica

struct Texto<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Texto<'a> {
    /// La siguiente palabra o llave. `None` al final.
    fn palabra(&mut self) -> Option<&'a [u8]> {
        while self.p < self.b.len() && es_blanco(self.b[self.p]) {
            self.p += 1;
        }
        let ini = self.p;
        while self.p < self.b.len() && !es_blanco(self.b[self.p]) {
            let llave = matches!(self.b[self.p], b'{' | b'}');
            if llave && self.p > ini {
                break;
            }
            self.p += 1;
            if llave {
                break;
            }
        }
        (self.p > ini).then(|| &self.b[ini..self.p])
    }
    /// Salta hasta detrás de la llave que cierra.
    fn saltar(&mut self) -> Res<&'a [u8]> {
        let (ini, mut n) = (self.p, 1);
        while self.p < self.b.len() {
            match self.b[self.p] {
                b'{' => n += 1,
                b'}' => n -= 1,
                _ => {}
            }
            self.p += 1;
            if n == 0 {
                return Ok(&self.b[ini..self.p - 1]);
            }
        }
        error("llaves sin cerrar en una función")
    }
}

fn ejecutar(g: &mut Grafo, t: &[u8], s: &mut Vec<Id>, nivel: u32) -> Res<()> {
    if nivel > 64 {
        return error("función demasiado anidada");
    }
    let mut t = Texto { b: t, p: 0 };
    let mut bloques: Vec<&[u8]> = Vec::new();
    macro_rules! sacar {
        () => {
            match s.pop() {
                Some(v) => v,
                None => return error("pila vacía en una función"),
            }
        };
    }
    while let Some(w) = t.palabra() {
        if w == b"{" {
            bloques.push(t.saltar()?);
            continue;
        }
        if s.len() > MAX_PILA || g.v.len() > MAX_NODOS {
            return error("función demasiado grande");
        }
        let entero = |g: &Grafo, i: Id| match g.valor(i) {
            Some(v) if v.fract() == 0.0 && v.abs() <= MAX_PILA as f64 => Ok(v as i64),
            _ => error("Galgo no acepta funciones con maniobras de pila que dependen de los datos"),
        };
        let uno = |op| Some((op, 1));
        let dos = |op| Some((op, 2));
        let sencillo = match w {
            b"add" => dos(Add),
            b"sub" => dos(Sub),
            b"mul" => dos(Mul),
            b"div" => dos(Div),
            b"idiv" => dos(Idiv),
            b"mod" => dos(Mod),
            b"neg" => uno(Neg),
            b"abs" => uno(Abs),
            b"ceiling" => uno(Techo),
            b"floor" => uno(Suelo),
            b"round" => uno(Redondo),
            b"truncate" | b"cvi" => uno(Trunca),
            b"sqrt" => uno(Raiz),
            b"sin" => uno(Sen),
            b"cos" => uno(Cos),
            b"atan" => dos(Atan),
            b"exp" => dos(Exp),
            b"ln" => uno(Ln),
            b"log" => uno(Log),
            b"lt" => dos(Menor),
            b"le" => dos(MenorIgual),
            b"eq" => dos(Igual),
            b"ne" => dos(Distinto),
            b"bitshift" => dos(Desplaza),
            _ => None,
        };
        if let Some((op, n)) = sencillo {
            let b = if n == 2 { sacar!() } else { 0 };
            let a = sacar!();
            s.push(g.op(op, a, b, 0));
            continue;
        }
        match w {
            b"gt" | b"ge" => {
                let (b, a) = (sacar!(), sacar!());
                s.push(g.op(if w == b"gt" { Menor } else { MenorIgual }, b, a, 0));
            }
            b"and" | b"or" | b"xor" => {
                let (b, a) = (sacar!(), sacar!());
                let l = g.logico[a as usize] && g.logico[b as usize];
                let op = match (w, l) {
                    (b"and", true) => Y,
                    (b"and", _) => YBits,
                    (b"or", true) => O,
                    (b"or", _) => OBits,
                    (_, true) => Oex,
                    _ => OexBits,
                };
                s.push(g.op(op, a, b, 0));
            }
            b"not" => {
                let a = sacar!();
                let op = if g.logico[a as usize] { No } else { NoBits };
                s.push(g.op(op, a, 0, 0));
            }
            b"cvr" => {}
            b"true" => s.push(g.logica(true)),
            b"false" => s.push(g.logica(false)),
            b"pop" => drop(sacar!()),
            b"dup" => {
                let a = sacar!();
                s.extend([a, a]);
            }
            b"exch" => {
                let (b, a) = (sacar!(), sacar!());
                s.extend([b, a]);
            }
            b"copy" => {
                let n = entero(g, sacar!())?;
                if n < 0 || n as usize > s.len() {
                    return error("pila vacía en una función");
                }
                s.extend_from_within(s.len() - n as usize..);
            }
            b"index" => {
                let n = entero(g, sacar!())?;
                if n < 0 || n as usize >= s.len() {
                    return error("pila vacía en una función");
                }
                s.push(s[s.len() - 1 - n as usize]);
            }
            b"roll" => {
                let (j, n) = (entero(g, sacar!())?, entero(g, sacar!())?);
                if n < 0 || n as usize > s.len() {
                    return error("pila vacía en una función");
                }
                if n > 0 {
                    let k = s.len() - n as usize;
                    s[k..].rotate_right(j.rem_euclid(n) as usize);
                }
            }
            b"if" | b"ifelse" => {
                let no = if w == b"ifelse" { bloques.pop() } else { Some(&[][..]) };
                let (Some(no), Some(si)) = (no, bloques.pop()) else { return error("condicional sin bloques") };
                let cond = sacar!();
                let mut otra = s.clone();
                ejecutar(g, si, s, nivel + 1)?;
                ejecutar(g, no, &mut otra, nivel + 1)?;
                if s.len() != otra.len() || s.iter().zip(&otra).any(|(&a, &b)| g.logico[a as usize] != g.logico[b as usize]) {
                    return error("Galgo no acepta condicionales que dejan pilas distintas");
                }
                for (a, &b) in s.iter_mut().zip(&otra) {
                    *a = g.op(Si, cond, *a, b);
                }
            }
            _ => match crate::objeto::numero(w).and_then(|o| o.num()) {
                Some(v) => s.push(g.k(v)),
                None => return error(format!("operador {} desconocido en una función", String::from_utf8_lossy(w))),
            },
        }
    }
    Ok(())
}

/// Corta el programa detrás de cada condicional de fuera.
fn cortar(t: &[u8]) -> Vec<&[u8]> {
    let (mut v, mut ini, mut nivel, mut i) = (Vec::new(), 0, 0, 0);
    while i < t.len() {
        match t[i] {
            b'{' => nivel += 1,
            b'}' => {
                nivel -= 1;
                if nivel == 0 {
                    let mut s = Texto { b: t, p: i + 1 };
                    if matches!(s.palabra(), Some(b"if" | b"ifelse")) {
                        v.push(&t[ini..s.p]);
                        (ini, i) = (s.p, s.p);
                        continue;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    v.push(&t[ini..]);
    v
}

// ------------------------------------------------------------------------------------------ código

#[derive(Clone, Copy)]
struct Ins {
    op: Op,
    d: u16,
    a: u16,
    b: u16,
    c: u16,
    e: u16,
    /// Si es una cadena de dos o tres cuentas, lo que se le hace al resultado con `c` y luego con `e`.
    cadena: Option<[u8; 3]>,
}
/// Una cuenta de una cadena: `x` es lo que se lleva e `y` el operando. Con 0, nada.
#[inline(always)]
fn eslabon<const O: u8>(x: f64, y: f64) -> f64 {
    match O {
        1 => x + y,
        2 => x - y,
        3 => y - x,
        4 => x * y,
        5 => (x < y) as u8 as f64,
        6 => (y < x) as u8 as f64,
        _ => x,
    }
}
/// El código de `op` como eslabón, si se puede. `detras` si lo que se lleva es el segundo operando.
fn codigo_de(op: Op, detras: bool) -> u8 {
    match (op, detras) {
        (Add, _) => 1,
        (Sub, false) => 2,
        (Sub, true) => 3,
        (Mul, _) => 4,
        (Menor, false) => 5,
        (Menor, true) => 6,
        _ => 0,
    }
}
/// Instrucciones sobre registros. Los primeros son la pila de entrada.
struct Codigo {
    ins: Vec<Ins>,
    fijos: Vec<(u16, f64)>,
    registros: usize,
    sal: Vec<u16>,
}
/// El destino nunca es uno de los operandos, ni un registro de entrada, ni una constante. Con `propias`, cada salida
/// tiene además un registro para ella sola.
fn generar(g: &Grafo, entradas: usize, sal: &[Id], propias: bool) -> Res<Codigo> {
    let nodos = g.alcance(sal);
    let en = |i: Id| nodos.binary_search(&i).unwrap();
    // Lo que solo usa otro nodo se calcula dentro de él, sin pasar por la memoria: cadenas de hasta tres cuentas.
    let mut usos = vec![0u32; nodos.len()];
    for &i in &nodos {
        let n = g.v[i as usize];
        [n.a, n.b, n.c][..operandos(n.op)].iter().for_each(|&x| usos[en(x)] += 1);
    }
    sal.iter().for_each(|&i| usos[en(i)] += 2);
    let mut largo = vec![1u8; nodos.len()];
    let mut previo: Vec<Option<(usize, bool)>> = vec![None; nodos.len()];
    let mut dentro = vec![false; nodos.len()];
    for (k, &i) in nodos.iter().enumerate() {
        let n = g.v[i as usize];
        if codigo_de(n.op, false) == 0 {
            continue;
        }
        let vale = |x: usize| usos[x] == 1 && largo[x] < 3 && matches!(g.v[nodos[x] as usize].op, Add | Sub | Mul);
        let mejor = [(en(n.a), false), (en(n.b), true)].into_iter().filter(|c| vale(c.0)).max_by_key(|c| largo[c.0]);
        if let Some((x, _)) = mejor {
            (previo[k], dentro[x], largo[k]) = (mejor, true, largo[x] + 1);
        }
    }
    // De cada nodo, los operandos que necesita en registros: los de la primera cuenta, y uno más por cada una de las otras.
    let ajenos = |k: usize| -> (Vec<Id>, [u8; 3], Op) {
        let (mut k, mut ops, mut cod) = (k, Vec::new(), Vec::new());
        while let Some((x, detras)) = previo[k] {
            let n = g.v[nodos[k] as usize];
            ops.push(if detras { n.a } else { n.b });
            cod.push(codigo_de(n.op, detras));
            k = x;
        }
        let n = g.v[nodos[k] as usize];
        let mut todos = [n.a, n.b, n.c][..operandos(n.op)].to_vec();
        todos.extend(ops.iter().rev());
        cod.push(codigo_de(n.op, false));
        cod.reverse();
        cod.resize(3, 0);
        (todos, [cod[0], cod[1], cod[2]], n.op)
    };
    let mut ultimo: Vec<usize> = (0..nodos.len()).collect();
    for k in (0..nodos.len()).filter(|&k| !dentro[k]) {
        ajenos(k).0.iter().for_each(|&x| ultimo[en(x)] = k);
    }
    sal.iter().for_each(|&i| ultimo[en(i)] = usize::MAX);
    let mut c = Codigo { ins: Vec::new(), fijos: Vec::new(), registros: entradas, sal: Vec::new() };
    let mut reg = vec![0u16; nodos.len()];
    let mut libres: Vec<u16> = Vec::new();
    for (k, &i) in nodos.iter().enumerate() {
        let n = g.v[i as usize];
        if dentro[k] {
            continue;
        }
        if n.op == Ent {
            reg[k] = n.a as u16;
            continue;
        }
        // Una constante no puede compartir registro: se escribe una sola vez.
        let r = if n.op == K { None } else { libres.pop() }.unwrap_or_else(|| {
            c.registros += 1;
            (c.registros - 1) as u16
        });
        if c.registros > u16::MAX as usize {
            return error("función demasiado grande");
        }
        reg[k] = r;
        if let Some(v) = g.valor(i) {
            c.fijos.push((r, v));
            continue;
        }
        let (ops, cadena, op) = ajenos(k);
        let o = |j: usize| ops.get(j).map_or(0, |&x| reg[en(x)]);
        c.ins.push(Ins { op, d: r, a: o(0), b: o(1), c: o(2), e: o(3), cadena: previo[k].map(|_| cadena) });
        let mut unicos = ops.clone();
        unicos.sort_unstable();
        unicos.dedup();
        for x in unicos {
            if ultimo[en(x)] == k && operandos(g.v[x as usize].op) > 0 {
                libres.push(reg[en(x)]);
            }
        }
    }
    for (j, &i) in sal.iter().enumerate() {
        let r = reg[en(i)];
        if propias && (operandos(g.v[i as usize].op) == 0 || sal[..j].contains(&i)) {
            c.ins.push(Ins { op: Copia, d: c.registros as u16, a: r, b: 0, c: 0, e: 0, cadena: None });
            c.sal.push(c.registros as u16);
            c.registros += 1;
        } else {
            c.sal.push(r);
        }
    }
    if c.registros > u16::MAX as usize {
        return error("función demasiado grande");
    }
    Ok(c)
}

type Fila = [f64; CARRILES];
/// Una cadena entera. Los tres números de `k` pasan a ser parámetros, uno por función.
fn primero(k: [u8; 3], r: &mut [Fila], q: [usize; 5], n: usize) {
    match k[0] {
        1 => segundo::<1>(k, r, q, n),
        2 => segundo::<2>(k, r, q, n),
        _ => segundo::<4>(k, r, q, n),
    }
}
#[inline(always)]
fn segundo<const A: u8>(k: [u8; 3], r: &mut [Fila], q: [usize; 5], n: usize) {
    match k[1] {
        1 => tercero::<A, 1>(k, r, q, n),
        2 => tercero::<A, 2>(k, r, q, n),
        3 => tercero::<A, 3>(k, r, q, n),
        4 => tercero::<A, 4>(k, r, q, n),
        5 => tercero::<A, 5>(k, r, q, n),
        _ => tercero::<A, 6>(k, r, q, n),
    }
}
#[inline(always)]
fn tercero<const A: u8, const B: u8>(k: [u8; 3], r: &mut [Fila], q: [usize; 5], n: usize) {
    match k[2] {
        0 => cadena::<A, B, 0>(r, q, n),
        1 => cadena::<A, B, 1>(r, q, n),
        2 => cadena::<A, B, 2>(r, q, n),
        3 => cadena::<A, B, 3>(r, q, n),
        4 => cadena::<A, B, 4>(r, q, n),
        5 => cadena::<A, B, 5>(r, q, n),
        _ => cadena::<A, B, 6>(r, q, n),
    }
}
#[inline(always)]
fn cadena<const A: u8, const B: u8, const C: u8>(r: &mut [Fila], [d, a, b, c, e]: [usize; 5], n: usize) {
    let p = r.as_mut_ptr();
    assert!([d, a, b, c, e].iter().all(|&x| x < r.len()) && ![a, b, c, e].contains(&d) && n <= CARRILES);
    // Filas dentro de la memoria, y la que se escribe no es ninguna de las que se leen.
    let (d, a, b, c, e) = unsafe { (&mut *p.add(d), &*p.add(a), &*p.add(b), &*p.add(c), &*p.add(e)) };
    for i in 0..n {
        d[i] = eslabon::<C>(eslabon::<B>(eslabon::<A>(a[i], b[i]), c[i]), e[i]);
    }
}
impl Codigo {
    fn memoria(&self) -> Vec<Fila> {
        let mut r = vec![[0.0; CARRILES]; self.registros];
        self.fijos.iter().for_each(|&(i, v)| r[i as usize] = [v; CARRILES]);
        r
    }
    /// Calcula los `n` primeros carriles. `fila` dice dónde está cada registro.
    fn correr(&self, r: &mut [Fila], fila: &[u16], n: usize) {
        let n = n.next_multiple_of(8).min(CARRILES);
        for i in &self.ins {
            if let Some(k) = i.cadena {
                let [d, a, b, c, e] = [i.d, i.a, i.b, i.c, i.e].map(|x| fila[x as usize] as usize);
                // Sin tercera cuenta, `e` no se mira.
                primero(k, r, [d, a, b, c, if k[2] > 0 { e } else { c }], n);
                continue;
            }
            let [d, a, b, c] = [i.d, i.a, i.b, i.c].map(|x| fila[x as usize] as usize);
            assert!(d != a && d != b && d != c || operandos(i.op) < 3);
            #[inline(always)]
            fn bucle(r: &mut [Fila], [d, a, b, c]: [usize; 4], n: usize, f: impl Fn(f64, f64, f64) -> f64) {
                // Se saca la fila de destino, y así no puede ser la de un operando.
                let p = r.as_mut_ptr();
                assert!(d < r.len() && a < r.len() && b < r.len() && c < r.len() && d != a && d != b && d != c && n <= CARRILES);
                // Cuatro filas dentro de la memoria, y la que se escribe no es ninguna de las que se leen.
                let (d, a, b, c) = unsafe { (&mut *p.add(d), &*p.add(a), &*p.add(b), &*p.add(c)) };
                for i in 0..n {
                    d[i] = f(a[i], b[i], c[i]);
                }
            }
            // Los operandos que no se usan apuntan a uno que sí: siempre son filas válidas y distintas del destino.
            let k = operandos(i.op);
            let q = [d, a, if k > 1 { b } else { a }, if k > 2 { c } else { a }];
            if let Sen | Cos = i.op {
                let coseno = i.op == Cos;
                bucle(r, q, n, |a, _, _| seno_corto(a, coseno));
                // Los muy grandes, y los que no son números, aparte.
                for l in 0..n {
                    if !(r[a][l].abs() < GRANDE) {
                        r[d][l] = seno(r[a][l], coseno);
                    }
                }
                continue;
            }
            macro_rules! con {
                ($($o:ident)*) => { match i.op { $($o => bucle(r, q, n, |a, b, c| calcular($o, a, b, c)),)* } };
            }
            con!(K Ent Add Sub Mul Div Idiv Mod Neg Abs Techo Suelo Redondo Trunca Raiz Sen Cos Atan Exp Ln Log Menor MenorIgual
                Igual Distinto Y O Oex No YBits OBits OexBits NoBits Desplaza Si Copia);
        }
    }
    fn evaluar(&self, pila: &mut Vec<Vec<f64>>) {
        let total = pila[0].len();
        let mut r = self.memoria();
        let fila: Vec<u16> = (0..self.registros as u16).collect();
        let mut sal = vec![vec![0.0; total]; self.sal.len()];
        for ini in (0..total).step_by(CARRILES) {
            let n = CARRILES.min(total - ini);
            for (r, p) in r.iter_mut().zip(pila.iter()) {
                r[..n].copy_from_slice(&p[ini..ini + n]);
            }
            self.correr(&mut r, &fila, n);
            for (s, &q) in sal.iter_mut().zip(&self.sal) {
                s[ini..ini + n].copy_from_slice(&r[q as usize][..n]);
            }
        }
        *pila = sal;
    }
}

// ------------------------------------------------------------------------------------------- bucle

/// Un bloque que se repite `vueltas` veces y deja la pila con la misma forma.
struct Bucle {
    vueltas: u64,
    /// Altura de la pila.
    alto: usize,
    codigo: Codigo,
    /// El mismo código sin los contadores que avanzan en cada vuelta, si se pueden llevar aparte, y lo que avanza cada uno.
    /// Entonces no se calculan vuelta a vuelta: su valor sale de las vueltas dadas al acabar.
    aparte: Option<(Codigo, Vec<(usize, f64)>)>,
    /// Posiciones de la pila que cambian. Sus valores nuevos son las primeras salidas del código, en el mismo orden.
    cambian: Vec<u16>,
    /// Si solo cambian mientras se cumpla una condición común, que es la última salida.
    condicion: bool,
    /// De `cambian`, las que solo se suman enteros, aunque sea a veces, sin que nadie las lea; y las demás. En un ciclo
    /// de las demás, un contador avanza lo mismo en cada periodo.
    contadores: Vec<usize>,
    nucleo: Vec<usize>,
    /// Si lo que deja el bucle en las posiciones del núcleo no llega a las salidas: entonces vale con acercarse a un ciclo.
    tolerante: bool,
}
/// Hasta aquí, los enteros de un `f64` son exactos.
const ENTEROS: f64 = (1u64 << 53) as f64;
/// Si `e` es `yo` más enteros que no dependen de él, aunque cuáles se sumen dependa de condiciones: entonces, sea cual sea
/// su valor, el que lleva se suma sin redondeos mientras siga siendo entero.
fn suma_entera(g: &Grafo, e: Id, yo: Id, visto: &mut HashMap<Id, bool>) -> bool {
    if e == yo {
        return true;
    }
    if let Some(&v) = visto.get(&e) {
        return v;
    }
    let n = g.v[e as usize];
    let entero = |i: Id| g.valor(i).is_some_and(|v| v.fract() == 0.0 && v.abs() < ENTEROS);
    let v = match n.op {
        Add => entero(n.b) && suma_entera(g, n.a, yo, visto) || entero(n.a) && suma_entera(g, n.b, yo, visto),
        Sub => entero(n.b) && suma_entera(g, n.a, yo, visto),
        Si => !g.depende(&[n.a], yo) && suma_entera(g, n.b, yo, visto) && suma_entera(g, n.c, yo, visto),
        _ => false,
    };
    visto.insert(e, v);
    v
}
impl Bucle {
    fn nuevo(g: &mut Grafo, ent: &[bool], sal: &[Id], vueltas: u64) -> Res<Bucle> {
        let propia: Vec<Id> = ent.iter().enumerate().map(|(i, &l)| g.ent(i, l)).collect();
        let cambian: Vec<u16> = (0..sal.len()).filter(|&i| sal[i] != propia[i]).map(|i| i as u16).collect();
        let mut nuevos: Vec<Id> = cambian.iter().map(|&i| sal[i as usize]).collect();
        let nodo = |i: Id| g.v[i as usize];
        let comun = nuevos.first().map(|&i| nodo(i)).filter(|n| n.op == Si).map(|n| n.a);
        let comun = comun.filter(|&c| nuevos.iter().zip(&cambian).all(|(&i, &k)| nodo(i).op == Si && nodo(i).a == c && nodo(i).c == propia[k as usize]));
        if comun.is_some() {
            nuevos.iter_mut().for_each(|i| *i = nodo(*i).b);
        }
        let mut todas = nuevos.clone();
        todas.extend(comun);
        // Lo que suma un contador en cada vuelta.
        let paso = |k: usize| -> Option<f64> {
            let (n, yo) = (nodo(nuevos[k]), propia[cambian[k] as usize]);
            let otro = if n.a == yo { n.b } else { n.a };
            let suma = n.op == Add && (n.a == yo || n.b == yo) || n.op == Sub && n.a == yo;
            let demas: Vec<Id> = todas.iter().enumerate().filter(|x| x.0 != k).map(|x| *x.1).collect();
            let v = g.valor(otro).filter(|v| v.fract() == 0.0 && v.abs() < ENTEROS)?;
            (suma && !g.depende(&demas, yo)).then_some(if n.op == Sub { -v } else { v })
        };
        let contador = |k: usize| {
            let (yo, demas) = (propia[cambian[k] as usize], todas.iter().enumerate().filter(|x| x.0 != k).map(|x| *x.1).collect::<Vec<Id>>());
            !g.depende(&demas, yo) && suma_entera(g, nuevos[k], yo, &mut HashMap::new())
        };
        let (contadores, nucleo): (Vec<usize>, Vec<usize>) = (0..cambian.len()).partition(|&k| contador(k));
        let fijos: Vec<usize> = contadores.iter().copied().filter(|&k| paso(k).is_some()).collect();
        let codigo = generar(g, ent.len(), &todas, true)?;
        // Sin los que avanzan en cada vuelta: fuera las instrucciones que los calculan, si nada más las usa.
        let aparte = (!fijos.is_empty()).then(|| {
            let mut c = Codigo { ins: codigo.ins.clone(), fijos: codigo.fijos.clone(), registros: codigo.registros, sal: codigo.sal.clone() };
            for &k in &fijos {
                let demas: Vec<Id> = todas.iter().enumerate().filter(|x| x.0 != k).map(|x| *x.1).collect();
                // La última que escribe en su registro: los de las salidas no se reutilizan.
                let d = codigo.sal[k];
                let j = c.ins.iter().rposition(|i| i.d == d && matches!(i.op, Add | Sub) && i.cadena.is_none())?;
                if g.depende(&demas, nuevos[k]) {
                    return None;
                }
                c.ins.remove(j);
            }
            Some((c, fijos.iter().map(|&k| (k, paso(k).unwrap())).collect()))
        });
        Ok(Bucle { vueltas, alto: ent.len(), codigo, aparte: aparte.flatten(), cambian, condicion: comun.is_some(), contadores, nucleo, tolerante: false })
    }

    fn evaluar(&self, o: &mut impl Origen) {
        if self.cambian.is_empty() {
            while let Some((lote, _)) = o.siguiente() {
                o.acabado(lote);
            }
            return;
        }
        let n = self.cambian.len();
        let mut r = self.codigo.memoria();
        let mut fila: Vec<u16> = (0..self.codigo.registros as u16).collect();
        let fijas: Vec<u16> = (0..self.alto as u16).filter(|i| !self.cambian.contains(i)).collect();
        // Con los contadores aparte, cada uno sigue en su registro con el valor del principio, y lo que sumarle por vuelta.
        let mut aparte = self.aparte.as_ref();
        let mut suma: Vec<Option<f64>> = vec![None; n];
        for &(k, s) in aparte.map_or(&[][..], |a| &a.1) {
            suma[k] = Some(s);
        }
        let mut codigo = aparte.map_or(&self.codigo, |a| &a.0);
        let lentas = &self.codigo.sal[..n];
        // Dónde se calcula el estado nuevo. Un contador aparte no se mueve.
        let mut nuevas: Vec<u16> = (0..n).map(|k| if suma[k].is_some() { self.cambian[k] } else { lentas[k] }).collect();
        // De cada carril: qué punto lleva (su lote y su posición), y en qué vuelta del reloj acaba.
        let (mut quien, mut fin) = ([(0u32, 0u32); CARRILES], [0u64; CARRILES]);
        // Estado guardado para detectar ciclos, cuándo se guardó, y cuándo se guarda otro.
        let mut viejo = vec![[0f64; CARRILES]; n];
        let (mut cuando, mut guardar) = ([0u64; CARRILES], [0u64; CARRILES]);
        // Si hay algo guardado. Y si casi se repetía: cuánto se había movido en un periodo, y cuándo se vuelve a mirar.
        let mut guardado = [false; CARRILES];
        let (mut distancia, mut confirmar) = ([0f64; CARRILES], [u64::MAX; CARRILES]);
        let mut reloj = 0u64;
        let mut activos = 0;
        // Si ha llegado un punto con el que un contador no sería exacto: entonces se calculan todos vuelta a vuelta.
        let mut juntar = false;
        // Pone en el carril `l` el punto siguiente, si queda alguno. El estado va a los registros `a`.
        macro_rules! cargar {
            ($l:expr, $a:expr) => {{
                let l = $l;
                match o.siguiente() {
                    Some((lote, i)) => {
                        let (p, i) = (o.pila(lote), i as usize);
                        for ((&k, &a), s) in self.cambian.iter().zip($a).zip(&suma) {
                            let v = p[k as usize][i];
                            r[fila[a as usize] as usize][l] = v;
                            if let Some(s) = s {
                                juntar |= !(v.fract() == 0.0 && v.abs() + s.abs() * self.vueltas as f64 <= ENTEROS);
                            }
                        }
                        for &k in &fijas {
                            r[fila[k as usize] as usize][l] = p[k as usize][i];
                        }
                        // Los ciclos tardan en aparecer, y la mayoría de los puntos acaba antes: hasta un rato después no se guarda.
                        (quien[l], fin[l], cuando[l], guardar[l], guardado[l]) = ((lote, i as u32), reloj + self.vueltas, reloj, reloj + 2 * MIRAR, false);
                        confirmar[l] = u64::MAX;
                        true
                    }
                    None => false,
                }
            }};
        }
        // El punto del carril `l` acaba con el estado de `sal`, después de `menos` vueltas menos de las que lleva el reloj.
        // Su sitio, en `a`, es para otro.
        macro_rules! acabar {
            ($l:expr, $sal:expr, $a:expr, $menos:expr) => {{
                let l = $l;
                let (lote, i) = quien[l];
                let hechas = (self.vueltas - (fin[l] - reloj) - $menos) as f64;
                let p = o.pila(lote);
                for ((&k, &s), m) in self.cambian.iter().zip($sal).zip(&suma) {
                    let v = r[fila[s as usize] as usize][l];
                    // Sin ninguna vuelta, ni sumar cero: un -0 se quedaría en 0.
                    p[k as usize][i as usize] = match m {
                        Some(m) if hechas > 0.0 => v + m * hechas,
                        _ => v,
                    };
                }
                o.acabado(lote);
                if !cargar!(l, $a) {
                    activos -= 1;
                    let u = activos;
                    for &a in $a.iter().chain(&fijas) {
                        let f = &mut r[fila[a as usize] as usize];
                        f[l] = f[u];
                    }
                    viejo.iter_mut().for_each(|v| v[l] = v[u]);
                    (quien[l], fin[l], cuando[l], guardar[l], guardado[l]) = (quien[u], fin[u], cuando[u], guardar[u], guardado[u]);
                    (distancia[l], confirmar[l]) = (distancia[u], confirmar[u]);
                }
            }};
        }
        while activos < CARRILES && cargar!(activos, &self.cambian) {
            activos += 1;
        }
        let mut primero = self.vueltas; // cuándo puede acabar alguno
        while activos > 0 {
            if juntar && aparte.is_some() {
                // Los contadores pasan a calcularse vuelta a vuelta, con lo que llevan hasta ahora.
                for l in 0..activos {
                    let hechas = (self.vueltas - (fin[l] - reloj)) as f64;
                    for (&k, m) in self.cambian.iter().zip(&suma) {
                        if let (Some(m), true) = (m, hechas > 0.0) {
                            r[fila[k as usize] as usize][l] += m * hechas;
                        }
                    }
                    // Lo guardado de los contadores no vale.
                    (guardar[l], guardado[l], confirmar[l]) = (reloj, false, u64::MAX);
                }
                (aparte, codigo) = (None, &self.codigo);
                suma.fill(None);
                nuevas.copy_from_slice(lentas);
            }
            codigo.correr(&mut r, &fila, activos);
            reloj += 1;
            if self.condicion {
                let c = fila[*codigo.sal.last().unwrap() as usize] as usize;
                // Valen 0 o 1. Con los bits, y no con un producto, se miran varios a la vez.
                if r[c][..activos].iter().fold(u64::MAX, |a, b| a & b.to_bits()) == 0 {
                    let cond = r[c];
                    // De atrás adelante: el que ocupa un hueco ya está mirado.
                    for l in (0..activos).rev().filter(|&l| cond[l] == 0.0) {
                        acabar!(l, &self.cambian, &nuevas, 1);
                    }
                }
            }
            for (&k, &n) in self.cambian.iter().zip(&nuevas) {
                fila.swap(k as usize, n as usize);
            }
            if reloj >= primero {
                for l in (0..activos).rev() {
                    if fin[l] <= reloj {
                        acabar!(l, &self.cambian, &self.cambian, 0);
                    }
                }
                primero = fin[..activos].iter().copied().min().unwrap_or(0);
            }
            if reloj % MIRAR == 0 {
                // Para todos a la vez, cuáles vuelven casi a lo guardado, de varios en varios: por la distancia relativa entre
                // los dos estados. Si no se tolera nada, los que vuelven a lo mismo, que luego se miran bit a bit.
                let (mut lejos, mut tam) = ([0f64; CARRILES], [0f64; CARRILES]);
                for &k in &self.nucleo {
                    let (f, v) = (&r[fila[self.cambian[k] as usize] as usize], &viejo[k]);
                    for l in 0..CARRILES {
                        let m = f[l].abs().max(v[l].abs());
                        (lejos[l], tam[l]) = (lejos[l] + (f[l] - v[l]) * (f[l] - v[l]), tam[l] + m * m);
                    }
                }
                let tolera = if self.tolerante { CERCA * CERCA } else { 0.0 };
                let cerca: [bool; CARRILES] = std::array::from_fn(|l| lejos[l] == 0.0 || lejos[l] <= tolera * tam[l]);
                for l in 0..activos {
                    if !(cerca[l] && guardado[l] || reloj >= guardar[l]) {
                        continue;
                    }
                    let ahora = |k: usize| r[fila[self.cambian[k] as usize] as usize][l];
                    let exacto = self.nucleo.iter().all(|&k| ahora(k).to_bits() == viejo[k][l].to_bits());
                    // Si vuelve casi, se mira cuánto ha cambiado en un periodo, y otra vez en el siguiente: si cada vez cambia
                    // ρ veces lo de antes, con ρ < 1, se está acercando a un ciclo, y lo que le queda por moverse es como
                    // mucho d·ρ/(1 - ρ). Un punto que deriva poco a poco no baja de ρ = 1.
                    let d = (lejos[l] / tam[l]).sqrt();
                    let casi = self.tolerante && guardado[l] && !exacto && d <= CERCA && tam[l] >= f64::MIN_POSITIVE;
                    let razon = d / distancia[l];
                    if guardado[l] && (exacto || casi && reloj == confirmar[l] && razon < 1.0 && d * razon / (1.0 - razon) <= CERCA) {
                        // Con este periodo todo se repite, salvo los contadores, que avanzan siempre lo mismo.
                        let periodo = reloj - cuando[l];
                        let saltos = (fin[l] - reloj) / periodo;
                        let exacto = |v: f64| v.fract() == 0.0 && v.abs() < 1e15;
                        let final_ = |k: usize| ahora(k) + (ahora(k) - viejo[k][l]) * saltos as f64;
                        // Aparte, los contadores son exactos hasta el final. Los demás, si son enteros.
                        let sueltos = || self.contadores.iter().copied().filter(|&k| suma[k].is_none());
                        if saltos > 0 && sueltos().all(|k| exacto(viejo[k][l]) && exacto(final_(k))) {
                            let v: Vec<f64> = sueltos().map(final_).collect();
                            for (k, v) in sueltos().zip(v) {
                                r[fila[self.cambian[k] as usize] as usize][l] = v;
                            }
                            fin[l] -= saltos * periodo;
                            primero = primero.min(fin[l].max(reloj + 1));
                            if fin[l] == reloj {
                                // Ha caído justo: no queda ninguna vuelta.
                                primero = reloj;
                            }
                            guardar[l] = u64::MAX;
                        }
                    } else if casi && (confirmar[l] == u64::MAX || reloj == confirmar[l]) {
                        // Se vuelve a mirar dentro de un periodo, desde aquí.
                        let periodo = reloj - cuando[l];
                        for k in 0..n {
                            viejo[k][l] = ahora(k);
                        }
                        (cuando[l], guardar[l], distancia[l], confirmar[l]) = (reloj, reloj + periodo, d, reloj + periodo);
                    } else if reloj >= guardar[l] {
                        for k in 0..n {
                            viejo[k][l] = ahora(k);
                        }
                        // La espera crece con lo que ya lleva: así el ciclo aparece poco después de empezar, por largo que sea.
                        let lleva = self.vueltas - (fin[l] - reloj);
                        (cuando[l], guardar[l], guardado[l], distancia[l]) = (reloj, reloj + (lleva / 4).max(MIRAR), true, f64::INFINITY);
                        confirmar[l] = u64::MAX;
                    }
                }
                if primero <= reloj {
                    for l in (0..activos).rev() {
                        if fin[l] <= reloj {
                            acabar!(l, &self.cambian, &self.cambian, 0);
                        }
                    }
                    primero = fin[..activos].iter().copied().min().unwrap_or(0);
                }
            }
        }
    }
}

/// De dónde salen los puntos de un bucle, y adónde va lo que calcula: a la pila de su lote.
trait Origen {
    /// El punto siguiente: su lote y su posición en él.
    fn siguiente(&mut self) -> Option<(u32, u32)>;
    fn pila(&mut self, lote: u32) -> &mut [Vec<f64>];
    /// Ha acabado un punto del lote.
    fn acabado(&mut self, lote: u32);
}
/// Todos los puntos en una sola pila.
struct Una<'a> {
    pila: &'a mut [Vec<f64>],
    sig: usize,
}
impl Origen for Una<'_> {
    fn siguiente(&mut self) -> Option<(u32, u32)> {
        self.pila.first().is_some_and(|c| self.sig < c.len()).then(|| {
            self.sig += 1;
            (0, self.sig as u32 - 1)
        })
    }
    fn pila(&mut self, _: u32) -> &mut [Vec<f64>] {
        self.pila
    }
    fn acabado(&mut self, _: u32) {}
}

/// Lotes que entran en el primer bucle de un programa según se van necesitando puntos.
struct Lotes<'a, S, E> {
    programa: &'a Programa,
    /// El paso del bucle.
    b: usize,
    vivos: Vec<Option<Vivo>>,
    /// El lote del que salen los puntos.
    actual: Option<u32>,
    siguiente: &'a mut S,
    entregar: &'a mut E,
}
struct Vivo {
    id: usize,
    pila: Vec<Vec<f64>>,
    puntos: usize,
    cargados: usize,
    /// Cargados que no han acabado.
    pendientes: usize,
}
impl<S: FnMut() -> Option<(usize, Vec<Vec<f64>>)>, E: FnMut(usize, Vec<Vec<f64>>)> Lotes<'_, S, E> {
    fn cerrar(&mut self, k: u32) {
        let mut v = self.vivos[k as usize].take().unwrap();
        self.programa.seguir(&mut v.pila, self.b + 1);
        (self.entregar)(v.id, v.pila);
    }
}
impl<S: FnMut() -> Option<(usize, Vec<Vec<f64>>)>, E: FnMut(usize, Vec<Vec<f64>>)> Origen for Lotes<'_, S, E> {
    fn siguiente(&mut self) -> Option<(u32, u32)> {
        loop {
            if let Some(k) = self.actual {
                let v = self.vivos[k as usize].as_mut().unwrap();
                if v.cargados < v.puntos {
                    (v.cargados, v.pendientes) = (v.cargados + 1, v.pendientes + 1);
                    return Some((k, v.cargados as u32 - 1));
                }
                self.actual = None;
                if v.pendientes == 0 {
                    self.cerrar(k);
                }
            }
            let (id, mut pila) = (self.siguiente)()?;
            let puntos = pila.first().map_or(0, |c| c.len());
            if puntos > 0 {
                for p in &self.programa.pasos[..self.b] {
                    let Paso::Recto(c) = p else { unreachable!() };
                    c.evaluar(&mut pila);
                }
            }
            let v = Vivo { id, pila, puntos, cargados: 0, pendientes: 0 };
            let k = match self.vivos.iter().position(|v| v.is_none()) {
                Some(k) => k,
                None => {
                    self.vivos.push(None);
                    self.vivos.len() - 1
                }
            };
            self.vivos[k] = Some(v);
            self.actual = Some(k as u32);
        }
    }
    fn pila(&mut self, k: u32) -> &mut [Vec<f64>] {
        &mut self.vivos[k as usize].as_mut().unwrap().pila
    }
    fn acabado(&mut self, k: u32) {
        let v = self.vivos[k as usize].as_mut().unwrap();
        v.pendientes -= 1;
        if v.pendientes == 0 && self.actual != Some(k) {
            self.cerrar(k);
        }
    }
}

// ---------------------------------------------------------------------------------------- programa

enum Paso {
    Recto(Codigo),
    Bucle(Bucle),
}
pub struct Programa {
    pasos: Vec<Paso>,
    salidas: usize,
}
/// Lo que le hace a la pila un corte del programa.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Efecto {
    /// Qué posiciones de la pila de entrada son booleanos.
    ent: Vec<bool>,
    sal: Vec<Id>,
}

impl Programa {
    /// `m` entradas y `n` salidas.
    pub fn compilar(t: &[u8], m: usize, n: usize) -> Res<Programa> {
        let mut t = t.to_vec();
        // Los comentarios son blancos.
        let mut dentro = false;
        for b in &mut t {
            dentro = (dentro || *b == b'%') && !matches!(*b, b'\n' | b'\r');
            if dentro {
                *b = b' ';
            }
        }
        let mut x = Texto { b: &t, p: 0 };
        if x.palabra() != Some(b"{") {
            return error("una función PostScript empieza por {");
        }
        let cuerpo = x.saltar()?;

        let mut g = Grafo::default();
        let mut vistos: HashMap<(&[u8], Vec<bool>), usize> = HashMap::new();
        let mut efectos: Vec<Efecto> = Vec::new();
        let mut cuales: HashMap<Efecto, usize> = HashMap::new();
        let mut orden: Vec<usize> = Vec::new();
        let mut pila = vec![false; m];
        for c in cortar(cuerpo) {
            let i = match vistos.get(&(c, pila.clone())) {
                Some(&i) => i,
                None => {
                    let mut s: Vec<Id> = pila.iter().enumerate().map(|(i, &l)| g.ent(i, l)).collect();
                    ejecutar(&mut g, c, &mut s, 0)?;
                    let e = Efecto { ent: pila.clone(), sal: s };
                    let i = *cuales.entry(e.clone()).or_insert(efectos.len());
                    if i == efectos.len() {
                        efectos.push(e);
                    }
                    vistos.insert((c, pila.clone()), i);
                    i
                }
            };
            orden.push(i);
            let sal = &efectos[i].sal;
            if sal.len() != pila.len() || sal.iter().zip(&pila).any(|(&s, &p)| g.logico[s as usize] != p) {
                pila = sal.iter().map(|&s| g.logico[s as usize]).collect();
            }
        }
        if pila.len() < n || pila[pila.len() - n..].contains(&true) {
            return error("la función no deja en la pila lo que dice su rango");
        }

        // Lo que se repite al menos cuatro veces seguidas es un bucle.
        let mut p = Programa { pasos: Vec::new(), salidas: n };
        // De cada bucle, su paso y dónde acaba en `orden`.
        let mut bucles: Vec<(usize, usize)> = Vec::new();
        let mut recto: Option<Efecto> = None;
        let mut i = 0;
        while i < orden.len() {
            let mut mejor = (1, 1);
            for periodo in 1..=8.min(orden.len() - i) {
                let iguales = orden[i..].iter().zip(&orden[i + periodo..]).take_while(|(a, b)| a == b).count();
                let veces = iguales / periodo + 1;
                if veces >= 4 && periodo * veces > mejor.0 * mejor.1 {
                    mejor = (periodo, veces);
                }
            }
            let (periodo, veces) = mejor;
            let mut e = efectos[orden[i]].clone();
            for &j in &orden[i + 1..i + periodo] {
                e.sal = g.componer(&e.sal, &efectos[j].sal);
            }
            if veces > 1 {
                if let Some(r) = recto.take() {
                    p.pasos.push(Paso::Recto(generar(&g, r.ent.len(), &r.sal, false)?));
                }
                p.pasos.push(Paso::Bucle(Bucle::nuevo(&mut g, &e.ent, &e.sal, veces as u64)?));
                bucles.push((p.pasos.len() - 1, i + periodo * veces));
            } else {
                recto = Some(match recto {
                    None => e,
                    Some(r) => Efecto { sal: g.componer(&r.sal, &e.sal), ent: r.ent },
                });
            }
            i += periodo * veces;
        }
        if let Some(mut r) = recto {
            r.sal.drain(..r.sal.len() - n);
            p.pasos.push(Paso::Recto(generar(&g, r.ent.len(), &r.sal, false)?));
        }
        // El último bucle tolera si las salidas no dependen de cómo deja el núcleo: se sigue con símbolos lo que viene
        // detrás, desde la pila con la que acaba.
        if let Some(&(k, fin)) = bucles.last() {
            let forma: Vec<bool> = efectos[orden[fin - 1]].sal.iter().map(|&x| g.logico[x as usize]).collect();
            let mut s: Vec<Id> = forma.iter().enumerate().map(|(i, &l)| g.ent(i, l)).collect();
            let propia = s.clone();
            for &j in &orden[fin..] {
                if efectos[j].ent != s.iter().map(|&x| g.logico[x as usize]).collect::<Vec<_>>() {
                    s.clear();
                    break;
                }
                s = g.componer(&s, &efectos[j].sal);
            }
            if let Paso::Bucle(b) = &mut p.pasos[k] {
                let nucleo: Vec<Id> = b.nucleo.iter().map(|&j| propia[b.cambian[j] as usize]).collect();
                b.tolerante = s.len() >= n && nucleo.iter().all(|&x| !g.depende(&s[s.len() - n..], x));
            }
        }
        Ok(p)
    }

    /// Si lleva bucles, y entonces cada punto puede costar mucho.
    pub fn tiene_bucles(&self) -> bool {
        self.pasos.iter().any(|p| matches!(p, Paso::Bucle(_)))
    }
    pub fn evaluar(&self, ent: Vec<Vec<f64>>, sal: &mut [Vec<f64>]) {
        if ent.first().is_none_or(|c| c.is_empty()) {
            return;
        }
        let mut pila = ent;
        self.seguir(&mut pila, 0);
        sal.iter_mut().zip(pila).for_each(|(s, p)| *s = p);
    }
    /// Como `evaluar`, pero con los puntos por lotes: los pide a `siguiente` según le hacen falta, y entrega cada lote en
    /// cuanto ha acabado. En el primer bucle, los carriles que se quedan libres pasan al lote siguiente sin esperar a los
    /// demás: solo se vacían al final.
    pub fn evaluar_lotes(&self, mut siguiente: impl FnMut() -> Option<(usize, Vec<Vec<f64>>)>, mut entregar: impl FnMut(usize, Vec<Vec<f64>>)) {
        let Some(b) = self.pasos.iter().position(|p| matches!(p, Paso::Bucle(_))) else {
            while let Some((id, ent)) = siguiente() {
                let mut sal = vec![Vec::new(); self.salidas];
                self.evaluar(ent, &mut sal);
                entregar(id, sal);
            }
            return;
        };
        let Paso::Bucle(bucle) = &self.pasos[b] else { unreachable!() };
        let mut o = Lotes { programa: self, b, vivos: Vec::new(), actual: None, siguiente: &mut siguiente, entregar: &mut entregar };
        bucle.evaluar(&mut o);
    }
    /// Los pasos de `de` en adelante. La pila queda con las salidas.
    fn seguir(&self, pila: &mut Vec<Vec<f64>>, de: usize) {
        if pila.first().is_none_or(|c| c.is_empty()) {
            pila.clear();
            pila.resize(self.salidas, Vec::new());
            return;
        }
        for p in &self.pasos[de..] {
            match p {
                Paso::Recto(c) => c.evaluar(pila),
                Paso::Bucle(b) => b.evaluar(&mut Una { pila, sig: 0 }),
            }
        }
        pila.drain(..pila.len() - self.salidas);
    }
    #[cfg(test)]
    fn vueltas(&self) -> Vec<u64> {
        self.pasos.iter().filter_map(|p| if let Paso::Bucle(b) = p { Some(b.vueltas) } else { None }).collect()
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    /// Intérprete directo, de referencia.
    fn directo(t: &mut Texto, s: &mut Vec<f64>, correr: bool) {
        let mut bloques: Vec<usize> = Vec::new();
        while let Some(w) = t.palabra() {
            match w {
                b"{" => {
                    bloques.push(t.p);
                    t.saltar().unwrap();
                }
                b"}" => return,
                _ if !correr => {}
                b"if" | b"ifelse" => {
                    let no = if w == b"ifelse" { bloques.pop() } else { None };
                    let si = bloques.pop().unwrap();
                    if let Some(p) = if s.pop().unwrap() != 0.0 { Some(si) } else { no } {
                        directo(&mut Texto { b: t.b, p }, s, true);
                    }
                }
                _ => {
                    if let Some(o) = crate::objeto::numero(w) {
                        s.push(o.num().unwrap());
                        continue;
                    }
                    let mut f = |n: usize, op: Op| {
                        let v = s.split_off(s.len() - n);
                        s.push(calcular(op, v[0], v.get(1).copied().unwrap_or(0.0), 0.0));
                    };
                    match w {
                        b"add" => f(2, Add),
                        b"sub" => f(2, Sub),
                        b"mul" => f(2, Mul),
                        b"div" => f(2, Div),
                        b"sin" => f(1, Sen),
                        b"sqrt" => f(1, Raiz),
                        b"neg" => f(1, Neg),
                        b"abs" => f(1, Abs),
                        b"mod" => f(2, Mod),
                        b"lt" => f(2, Menor),
                        b"le" => f(2, MenorIgual),
                        b"gt" => {
                            f(2, MenorIgual);
                            f(1, No);
                        }
                        b"pop" => drop(s.pop()),
                        b"dup" => s.push(*s.last().unwrap()),
                        b"exch" => {
                            let n = s.len();
                            s.swap(n - 1, n - 2);
                        }
                        b"copy" => {
                            let n = s.pop().unwrap() as usize;
                            s.extend_from_within(s.len() - n..);
                        }
                        b"index" => {
                            let n = s.pop().unwrap() as usize;
                            s.push(s[s.len() - 1 - n]);
                        }
                        b"roll" => {
                            let (j, n) = (s.pop().unwrap() as i64, s.pop().unwrap() as usize);
                            let k = s.len() - n;
                            s[k..].rotate_right(j.rem_euclid(n as i64) as usize);
                        }
                        _ => panic!("{}", String::from_utf8_lossy(w)),
                    }
                }
            }
        }
    }
    fn comparar(t: &str, n: usize, puntos: &[(f64, f64)]) -> Programa {
        let p = Programa::compilar(t.as_bytes(), 2, n).unwrap_or_else(|e| panic!("{}", e.0));
        let mut sal = vec![vec![]; n];
        p.evaluar(vec![puntos.iter().map(|p| p.0).collect(), puntos.iter().map(|p| p.1).collect()], &mut sal);
        for (i, q) in puntos.iter().enumerate() {
            let mut s = vec![q.0, q.1];
            let mut x = Texto { b: t.as_bytes(), p: 0 };
            x.palabra();
            directo(&mut x, &mut s, true);
            let v: Vec<f64> = sal.iter().map(|c| c[i]).collect();
            assert!(v.iter().zip(&s[s.len() - n..]).all(|(a, b)| a == b || a.is_nan() && b.is_nan()), "{q:?}: {v:?} y no {s:?}");
        }
        p
    }
    fn rejilla(n: usize, a: f64, b: f64) -> Vec<(f64, f64)> {
        (0..n * n).map(|i| (a + (b - a) * (i % n) as f64 / n as f64, a + (b - a) * (i / n) as f64 / n as f64)).collect()
    }

    #[test]
    fn programas_rectos() {
        let p = rejilla(17, -3.0, 5.0);
        comparar("{ 2 copy mul sin 1 add 3 1 roll exch sub abs sqrt }", 2, &p);
        comparar("{ add dup 0 lt { neg } { 2 mul } ifelse dup 3 gt { pop 3 } if }", 1, &p);
        comparar("{ 2 copy lt { exch } if 1 index 0 lt { dup mul } { 0.5 { } pop mul } ifelse }".replace("{ } pop ", "").as_str(), 2, &p);
        assert!(Programa::compilar(b"{ pop % otro }\n 2 mul }", 2, 1).is_ok());
        assert!(Programa::compilar(b"{ pop pop pop }", 2, 1).is_err());
        assert!(Programa::compilar(b"{ 1 2 { if }", 2, 1).is_err());
    }
    #[test]
    fn bucles_desenrollados() {
        // Tres formas de escribir la misma vuelta: z = z² + c mientras |z|² < 4, contando.
        let f = [
            "2 copy dup mul exch dup mul add 4 lt {2 copy mul 2 mul 3 1 roll dup mul exch dup mul exch sub 4 index add exch 3 index add 3 -1 roll 1 add 3 1 roll} if ",
            "2 copy dup mul exch 1 copy mul add 4 exch gt {2 copy mul 2 exch mul 3 -2 roll dup mul exch dup mul exch neg add 4 index add exch 3 index exch add 3 2 roll 1 add 3 1 roll} if\n",
            "2 copy 0 index mul 2 1 roll dup mul add 4 lt {2 copy mul 2 mul 3 1 roll dup mul 2 -1 roll dup mul exch sub 4 index add exch 3 index add 3 -1 roll 1 add 3 1 roll} if ",
        ];
        for vueltas in [5, 200, 3001] {
            let t: String = (0..vueltas).map(|i| f[i * i % 3]).collect();
            let p = comparar(&format!("{{ 0 0 0 {t} pop pop 3 1 roll pop pop }}"), 1, &rejilla(if vueltas > 999 { 37 } else { 60 }, -2.0, 2.0));
            assert_eq!(p.vueltas(), [vueltas as u64 - 1]);
        }
        // Sin condición común, y con un contador que sí se usa.
        let t = "dup 2 mod 0 gt { exch 0.5 mul 1 add exch } { exch 3 sub exch } ifelse 1 add ".repeat(57);
        assert_eq!(comparar(&format!("{{ exch pop 0 {t} }}"), 2, &rejilla(20, -9.0, 9.0)).vueltas(), [56]);
        // Un ciclo exacto de periodo 3 con un contador: las vueltas que quedan se saltan.
        let t = "3 1 roll exch 3 -1 roll 4 1 roll 4 -1 roll 7 add 0 1 lt { 0 pop } if ".repeat(1000);
        comparar(&format!("{{ 5 0 {t} pop }}"), 3, &rejilla(9, 0.0, 9.0));
    }
    #[test]
    fn senos_en_grados() {
        for i in -40000..40000 {
            let x = i as f64 * 0.37 + 0.001 * (i % 7) as f64;
            for coseno in [false, true] {
                let libm = if coseno { x.to_radians().cos() } else { x.to_radians().sin() };
                let v = seno(x, coseno);
                // Lo de libm lleva el redondeo de pasar a radianes, que crece con el ángulo.
                assert!((v - libm).abs() <= 4e-16 + x.abs() * 3e-18, "{x} {coseno}: {v} y {libm}");
                assert_eq!(v.to_bits(), seno_corto(x, coseno).to_bits());
            }
        }
        // Exactos en los múltiplos de 90 (con 0 y -0 por iguales).
        for (x, s, c) in [(0.0f64, 0.0, 1.0), (90.0, 1.0, 0.0), (180.0, 0.0, -1.0), (270.0, -1.0, 0.0), (-90.0, -1.0, 0.0), (720.0, 0.0, 1.0)] {
            assert_eq!((seno(x, false), seno(x, true)), (s, c));
        }
        assert!((seno(30.0, false) - 0.5).abs() < 1.2e-16 && (seno(60.0, true) - 0.5).abs() < 1.2e-16);
        // Los enormes, por su resto: los múltiplos de 360 son 0.
        assert_eq!(seno(360.0 * 2f64.powi(60), false), 0.0);
        assert_eq!(seno(1e300, true), seno(1e300 % 360.0, true));
        assert!(seno(f64::INFINITY, false).is_nan() && seno(f64::NAN, true).is_nan());
    }
    #[test]
    fn contadores_aparte() {
        // z = z² + c en la recta, contando desde la segunda entrada. Los primeros puntos empiezan a contar en un entero,
        // y luego llega uno que no: desde ahí, todos vuelta a vuelta.
        let t = format!("{{ 0 {} 3 -1 roll pop }}", "dup dup mul 4 lt { dup mul 2 index add exch 1 add exch } if ".repeat(300));
        let mut p: Vec<(f64, f64)> = (0..400).map(|i| (-2.0 + 2.3 * i as f64 / 400.0, 5.0)).collect();
        p.extend((0..400).map(|i| (-2.0 + 2.3 * i as f64 / 400.0, 0.25 + i as f64)));
        let q = comparar(&t, 2, &p);
        assert!(q.pasos.iter().any(|p| matches!(p, Paso::Bucle(b) if b.aparte.is_some())));
        // Un contador que no cabe entero en un f64 al final.
        comparar(&t, 2, &[(-1.0, 9007199254740900.0), (0.1, -3.0)]);
    }
    #[test]
    fn contadores_a_veces() {
        let contador = |p: &Programa| p.pasos.iter().any(|p| matches!(p, Paso::Bucle(b) if !b.contadores.is_empty() && b.aparte.is_none()));
        // z = z² + c contando, y detrás otro condicional que también cambia z: el contador solo avanza a veces.
        let m = "2 copy dup mul exch dup mul add 4 lt {2 copy mul 2 mul 3 1 roll dup mul exch dup mul exch sub 4 index add exch 3 index add 3 -1 roll 1 add 3 1 roll} if ";
        let trampa = "2 copy 900 mul sin exch 700 mul sin mul 0.97 gt { exch pop 100 exch } if ";
        let mut p = rejilla(14, -2.0, 1.0);
        p.extend([(-0.75, 0.01), (0.2501, 0.0), (-1.25, 0.001), (0.25, 0.0), (-0.1225, 0.7448), (-0.1, 0.1), (0.3, 0.0)]);
        let q = comparar(&format!("{{ 0 0 0 {} pop pop 3 1 roll pop pop }}", (m.to_string() + trampa).repeat(1500)), 1, &p);
        assert!(contador(&q) && q.pasos.iter().any(|p| matches!(p, Paso::Bucle(b) if b.tolerante)));
        // Un ciclo de periodo 2 en el que el contador sube en una vuelta y baja en la otra. Si no empieza entero, vuelta a vuelta.
        let t = format!("{{ {} exch pop }}", "exch neg exch 1 index 0 gt { 1 add } { 2 sub } ifelse ".repeat(1001));
        let mut p = rejilla(9, -4.0, 4.0);
        p.extend([(1.0, 9007199254740000.0), (0.0, 3.0), (-0.0, 3.0)]);
        assert!(contador(&comparar(&t, 1, &p)));
        // Lo que se suma no es entero: no es un contador.
        let t = format!("{{ {} exch pop }}", "exch neg exch 1 index 0 gt { 0.1 add } if ".repeat(500));
        assert!(!contador(&comparar(&t, 1, &rejilla(9, -4.0, 4.0))));
    }
    #[test]
    fn casi_ciclos() {
        // z = z² + c contando, y z se tira al acabar: basta con acercarse a un ciclo. Lo que cuenta es lo mismo.
        let m = "2 copy dup mul exch dup mul add 4 lt {2 copy mul 2 mul 3 1 roll dup mul exch dup mul exch sub 4 index add exch 3 index add 3 -1 roll 1 add 3 1 roll} if ";
        let tolera = |p: &Programa| p.pasos.iter().any(|p| matches!(p, Paso::Bucle(b) if b.tolerante));
        let mut p = rejilla(12, -2.0, 1.0);
        p.extend([(-0.75, 0.01), (0.2501, 0.0), (-1.25, 0.001), (0.25, 0.0), (-0.1225, 0.7448)]);
        assert!(tolera(&comparar(&format!("{{ 0 0 0 {} pop pop 3 1 roll pop pop }}", m.repeat(2000)), 1, &p)));
        // Si z sale, no.
        assert!(!tolera(&comparar(&format!("{{ 0 0 0 {} pop }}", m.repeat(300)), 1, &p)));
        // x avanza poco a poco hasta pasar de 1: casi vuelve a lo mismo, pero no se acerca a nada.
        let t = format!("{{ 0 {} 3 1 roll pop pop }}", "2 index 1 lt { 3 -1 roll 2 index add 3 1 roll 1 add } if ".repeat(6000));
        let mut p = Vec::new();
        for paso in [2.5e-11, 1e-11, 4e-11, 3e-12] {
            p.extend([100.0, 1000.0, 3000.0, 5000.0, 5999.5, -1.0].map(|k| (1.0 - k * paso, paso)));
        }
        assert!(tolera(&comparar(&t, 1, &p)));
    }
    #[test]
    fn por_lotes() {
        let t = format!("{{ 0 0 0 {} pop pop 3 1 roll pop pop }}", "2 copy dup mul exch dup mul add 4 lt {2 copy mul 2 mul 3 1 roll dup mul exch dup mul exch sub 4 index add exch 3 index add 3 -1 roll 1 add 3 1 roll} if ".repeat(500));
        let p = Programa::compilar(t.as_bytes(), 2, 1).unwrap();
        let puntos = rejilla(50, -2.0, 1.0);
        let mut todo = vec![vec![]];
        p.evaluar(vec![puntos.iter().map(|p| p.0).collect(), puntos.iter().map(|p| p.1).collect()], &mut todo);
        // Lotes de tamaños variados, también vacíos.
        let mut lotes = Vec::new();
        let (mut i, mut k) = (0, 0);
        while i < puntos.len() {
            let n = [0, 1, 7, 300, 64, 2, 0, 513][k % 8].min(puntos.len() - i);
            lotes.push((i, n));
            (i, k) = (i + n, k + 1);
        }
        let mut sig = lotes.iter().enumerate();
        let mut vistos = vec![false; lotes.len()];
        p.evaluar_lotes(
            || sig.next().map(|(id, &(i, n))| (id, vec![puntos[i..i + n].iter().map(|p| p.0).collect(), puntos[i..i + n].iter().map(|p| p.1).collect()])),
            |id, sal| {
                let (i, n) = lotes[id];
                assert!(!vistos[id] && sal.len() == 1 && sal[0].len() == n);
                vistos[id] = true;
                assert_eq!(sal[0], todo[0][i..i + n]);
            },
        );
        assert!(vistos.iter().all(|&v| v));
    }
}
