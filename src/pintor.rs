//! Rasterizador: pinta piezas sobre un lienzo RGBA premultiplicado en coma flotante.
//!
//! Todo se pinta por el área que cubre, sin engordar nada. Un path se acumula en dos planos y se revela al final:
//! - `vueltas`: área con signo. Sumando cada fila de izquierda a derecha sale el número medio de vueltas del píxel, que
//!   es la cobertura exacta si las aristas no se cruzan dentro de él.
//! - `fino`: espesor óptico de lo que es mucho más estrecho que un píxel (agujas, trazos). Miles de agujas al azar dentro
//!   de un píxel se tapan unas a otras: la parte cubierta es 1 - exp(-área), no el área.
//!
//! Los dos son sumas, así que un path se puede repartir entre hilos y juntar después.
use crate::contenido::{es_rectangulo, sub, Caja, Contexto, Efecto, Estilo, Mascara, Modo, Pieza, Recorte, Tipo, Tramo};
use crate::documento::Res;
use crate::pintura::Pintura;
use std::f32::consts::PI;
use std::ops::Range;
use std::sync::Arc;

/// Un triángulo o un trazo más estrecho que esto, en píxeles, va al plano fino.
const FINO: f32 = 0.25;
/// Cobertura que no se distingue de cero con los errores de redondeo de las sumas.
const NADA: f32 = 1e-5;

/// Una franja de filas `f0..f1` de una imagen de `w` columnas.
pub struct Lienzo {
    pub w: usize,
    pub f0: usize,
    pub px: Vec<[f32; 4]>,
    /// Columnas tocadas de cada fila.
    pub suc: Vec<[u32; 2]>,
    /// Lo único que hace falta que quede bien, en filas del lienzo: x0, y0, x1, y1.
    ventana: [usize; 4],
}
const TODO: [usize; 4] = [0, 0, usize::MAX, usize::MAX];
const LIMPIA: [u32; 2] = [u32::MAX, 0];

impl Lienzo {
    pub fn nuevo(w: usize, f0: usize, f1: usize) -> Lienzo {
        Lienzo { w, f0, px: vec![[0.0; 4]; w * (f1 - f0)], suc: vec![LIMPIA; f1 - f0], ventana: TODO }
    }
    #[inline(always)]
    fn marcar(&mut self, f: usize, x0: usize, x1: usize) {
        let s = &mut self.suc[f];
        *s = [s[0].min(x0 as u32), s[1].max(x1 as u32)];
    }
    /// Todos los píxeles, y deja el lienzo limpio.
    pub fn sacar(&mut self) -> Vec<[f32; 4]> {
        let px = self.px[..self.w * self.suc.len()].to_vec();
        self.limpiar();
        px
    }
    /// Funde lo tocado en `o`, que queda limpio, con lo que hay. Todo con la opacidad `alfa`, y la de la máscara y la del
    /// recorte, si los hay.
    fn fundir(&mut self, o: &mut Lienzo, modo: Modo, alfa: f32, rec: Option<&Recorte>, mascara: Option<(&Mascara, &Lienzo)>) {
        let tapa = rec.filter(|r| r.tiene_mascara()).map(|r| r.tapa());
        for f in 0..o.suc.len() {
            let [a, b] = std::mem::replace(&mut o.suc[f], LIMPIA);
            if a >= b {
                continue;
            }
            let (mut a, mut b) = (a as usize, b as usize);
            let todo = f * self.w + a..f * self.w + b;
            let y = f + self.f0;
            if let Some(r) = rec {
                let fuera = (y as i32) < r.caja[1] || y as i32 >= r.caja[3];
                (a, b) = (a.max(r.caja[0].max(0) as usize), if fuera { a } else { b.min(r.caja[2].max(0) as usize) });
            }
            if let Some(t) = tapa {
                let (x0, x1) = t.limites(y);
                (a, b) = (a.max(x0), b.min(x1));
            }
            if a < b {
                let fila = f * self.w + a..f * self.w + b;
                let s = &mut o.px[fila.clone()];
                if let Some(t) = tapa {
                    t.bordes(y, a, s, |s, v| *s = s.map(|c| c * v));
                }
                atenuar(s, alfa, mascara.map(|(m, l)| (m, &l.px[fila.clone()])));
                self.marcar(f, a, b);
                mezclar_fila(modo, &mut self.px[fila], s);
            }
            o.px[todo].fill([0.0; 4]);
        }
    }
    /// Caja de lo tocado.
    fn tocado(&self) -> [usize; 4] {
        let mut c = VACIA;
        for (f, &[a, b]) in self.suc.iter().enumerate().filter(|(_, s)| s[0] < s[1]) {
            c = [c[0].min(a as usize), c[1].min(f), c[2].max(b as usize), f + 1];
        }
        c
    }
    /// Lo deja a cero.
    fn limpiar(&mut self) {
        for f in 0..self.suc.len() {
            let [a, b] = std::mem::replace(&mut self.suc[f], LIMPIA);
            if a < b {
                self.px[f * self.w + a as usize..f * self.w + b as usize].fill([0.0; 4]);
            }
        }
        self.ventana = TODO;
    }
    /// Pasa el lienzo entero a bytes RGB y lo deja limpio.
    pub fn acabar(&mut self, sal: &mut [u8]) {
        for (f, sal) in sal.chunks_exact_mut(3 * self.w).enumerate() {
            sal.fill(255);
            let [a, b] = std::mem::replace(&mut self.suc[f], LIMPIA).map(|v| v as usize);
            if a < b {
                let fila = &mut self.px[f * self.w + a..f * self.w + b];
                Self::a_rgb(fila, &mut sal[3 * a..3 * b]);
                fila.fill([0.0; 4]);
            }
        }
    }
    /// A bytes RGB sobre papel blanco.
    pub fn a_rgb(px: &[[f32; 4]], sal: &mut [u8]) {
        for (p, s) in px.iter().zip(sal.chunks_exact_mut(3)) {
            let papel = 1.0 - p[3];
            // Acotando antes de convertir, los cuatro van a la vez. Lo que no es un número queda en cero.
            let q = p.map(|v| {
                let v = (v + papel) * 255.0 + 0.5;
                let v = if v > 0.0 { v } else { 0.0 };
                unsafe { (if v < 255.0 { v } else { 255.0 }).to_int_unchecked::<i32>() }
            });
            (0..3).for_each(|i| s[i] = q[i] as u8);
        }
    }
}
/// Multiplica unos píxeles por la opacidad `alfa` y la de una máscara suave.
fn atenuar(s: &mut [[f32; 4]], alfa: f32, mascara: Option<(&Mascara, &[[f32; 4]])>) {
    if let Some((m, p)) = mascara {
        for (s, p) in s.iter_mut().zip(p) {
            let k = alfa * m.valor(p);
            *s = s.map(|v| v * k);
        }
    } else if alfa != 1.0 {
        s.iter_mut().for_each(|s| *s = s.map(|v| v * alfa));
    }
}
fn encima(d: &mut [[f32; 4]], s: &[[f32; 4]]) {
    for (d, s) in d.iter_mut().zip(s) {
        let k = 1.0 - s[3];
        for i in 0..4 {
            d[i] = d[i] * k + s[i];
        }
    }
}

impl Mascara {
    /// Lo que deja pasar donde su grupo ha dejado el color `p`.
    #[inline(always)]
    fn valor(&self, p: &[f32; 4]) -> f32 {
        let v = if self.luminosidad { luminosidad([p[0], p[1], p[2]]) + (1.0 - p[3]) * self.fondo } else { p[3] };
        match &self.traslado {
            None => v,
            Some(t) => {
                let s = v.clamp(0.0, 1.0) * (t.len() - 1) as f32;
                let i = (s as usize).min(t.len() - 2);
                t[i] + (t[i + 1] - t[i]) * (s - i as f32)
            }
        }
    }
}

/// Prepara todas las pinturas de una lista de dibujo.
pub fn preparar_todo(t: &Tramo, cx: &Contexto) -> Res<()> {
    let mut v = Vec::new();
    t.todas(&mut v);
    v.iter().try_for_each(|p| p.preparar(cx))
}

/// Plano de sumas, con dos columnas y una fila de más para no comprobar los bordes.
struct Plano {
    v: Vec<f32>,
    /// Zona tocada: x0, y0, x1, y1. Vacía si x0 >= x1.
    caja: [usize; 4],
}
const VACIA: [usize; 4] = [usize::MAX, usize::MAX, 0, 0];

impl Default for Plano {
    fn default() -> Self {
        Plano { v: Vec::new(), caja: VACIA }
    }
}
impl Plano {
    fn vacio(&self) -> bool {
        self.caja[2] == 0
    }
    #[inline(always)]
    fn marcar(&mut self, x0: usize, y0: usize, x1: usize, y1: usize) {
        let c = &mut self.caja;
        *c = [c[0].min(x0), c[1].min(y0), c[2].max(x1), c[3].max(y1)];
    }
    /// Suma otro plano y lo deja a cero.
    fn sumar(&mut self, o: &mut Plano, paso: usize) {
        if o.vacio() {
            return;
        }
        if self.vacio() {
            std::mem::swap(self, o);
            return;
        }
        let c = o.caja;
        for f in c[1]..c[3] {
            let r = f * paso + c[0]..f * paso + c[2] + 2;
            for (a, b) in self.v[r.clone()].iter_mut().zip(&mut o.v[r]) {
                *a += std::mem::take(b);
            }
        }
        self.marcar(c[0], c[1], c[2], c[3]);
        o.caja = VACIA;
    }
    /// Copia las filas `f0..f0 + h` de otro. Este está a cero, y tiene memoria para `filas`.
    fn copiar(&mut self, o: &Plano, paso: usize, f0: usize, h: usize, filas: usize) {
        let [x0, y0, x1, y1] = o.caja;
        let (y0, y1) = (y0.max(f0), y1.min(f0 + h));
        if o.vacio() || y0 >= y1 {
            return;
        }
        if self.v.is_empty() {
            self.v = vec![0.0; paso * (filas + 1)];
        }
        for f in y0..y1 {
            let r = |f: usize| f * paso + x0..f * paso + x1 + 2;
            self.v[r(f - f0)].copy_from_slice(&o.v[r(f)]);
        }
        self.caja = [x0, y0 - f0, x1, y1 - f0];
    }
}

/// Lo acumulado de un path, a falta de revelarlo.
#[derive(Default)]
pub struct Acumulado {
    vueltas: Plano,
    fino: Plano,
    /// Para no pedirlos en cada path: la cobertura y los colores de una fila.
    cob: Vec<f32>,
    colores: Vec<[f32; 4]>,
}

pub struct Pintor {
    w: usize,
    /// Primera fila y número de filas.
    f0: usize,
    h: usize,
    /// Filas para las que hay memoria.
    filas: usize,
    pub lz: Lienzo,
    ac: Acumulado,
    contorno: Vec<[f32; 2]>,
    vuelta: Vec<[f32; 2]>,
    /// Lienzos limpios para los grupos.
    limpios: Vec<Lienzo>,
    /// La última máscara suave usada, ya pintada.
    mascara: Option<(Arc<Mascara>, Lienzo)>,
}

impl Pintor {
    pub fn nuevo(w: usize, f0: usize, f1: usize) -> Pintor {
        Pintor {
            w,
            f0,
            h: f1 - f0,
            filas: f1 - f0,
            lz: Lienzo::nuevo(w, f0, f1),
            ac: Acumulado::default(),
            contorno: Vec::new(),
            vuelta: Vec::new(),
            limpios: Vec::new(),
            mascara: None,
        }
    }

    /// Uno que solo acumula, o que pinta en lienzos prestados de tantas filas como mucho.
    pub fn sin_lienzo(w: usize, filas: usize) -> Pintor {
        Pintor { h: filas, filas, ..Pintor::nuevo(w, 0, 0) }
    }
    /// Pinta en otro lienzo.
    pub fn sobre(&mut self, lz: &mut Lienzo, f: impl FnOnce(&mut Pintor)) {
        self.mover(lz.f0, lz.f0 + lz.suc.len());
        std::mem::swap(&mut self.lz, lz);
        f(self);
        std::mem::swap(&mut self.lz, lz);
    }

    /// Lo lleva a otra franja, de tantas filas como la primera o menos. El lienzo tiene que estar limpio.
    pub fn mover(&mut self, f0: usize, f1: usize) {
        if let Some((_, mut l)) = self.mascara.take() {
            l.limpiar();
            self.limpios.push(l);
        }
        (self.f0, self.h) = (f0, f1 - f0);
        for l in self.limpios.iter_mut().chain([&mut self.lz]) {
            l.f0 = f0;
            l.suc.resize(f1 - f0, LIMPIA);
        }
    }

    /// Pinta piezas completas.
    pub fn pintar(&mut self, t: &Tramo, piezas: Range<usize>) {
        let mut i = piezas.start;
        while i < piezas.end {
            i = self.pintar_una(t, i);
        }
    }
    /// Pinta unas cuantas, con lo que lleven dentro.
    pub fn pintar_estas(&mut self, t: &Tramo, piezas: &[u32]) {
        for &i in piezas {
            self.pintar_una(t, i as usize);
        }
    }
    /// Pinta una pieza y devuelve la siguiente.
    #[inline(always)]
    fn pintar_una(&mut self, t: &Tramo, i: usize) -> usize {
        let p = &t.piezas[i];
        let dentro = i + 1..if p.tipo == Tipo::Grupo { p.b as usize } else { i + 1 };
        let sig = dentro.end;
        let rec = p.recorte.checked_sub(1).map(|i| &*t.recortes[i as usize]);
        if rec.is_some_and(|r| r.caja[0] >= r.caja[2] || r.caja[1].max(self.f0 as i32) >= r.caja[3].min((self.f0 + self.h) as i32)) {
            return sig;
        }
        if p.efecto == 0 && p.tipo != Tipo::Grupo {
            self.pieza(t, p, rec);
            return sig;
        }
        let tenue = p.tipo == Tipo::Trazo && p.pintura == 0 && t.estilos[p.estilo as usize].tono < 1.0;
        if !tenue && !matches!(p.tipo, Tipo::Grupo | Tipo::Nada | Tipo::Cajas) {
            self.acumular(t, p.a, p.b, p.tipo, t.estilos.get(p.estilo as usize));
            let mut ac = std::mem::take(&mut self.ac);
            self.revelar_pieza(&mut ac, t, p);
            self.ac = ac;
            return sig;
        }
        // Se pinta aparte, y se funde de una vez.
        let mut otro = self.limpio();
        std::mem::swap(&mut self.lz, &mut otro);
        if p.tipo == Tipo::Grupo {
            self.pintar(t, dentro);
            std::mem::swap(&mut self.lz, &mut otro);
            self.fundir(otro, t, p, p.color[3], rec);
        } else {
            self.pieza(t, p, rec);
            std::mem::swap(&mut self.lz, &mut otro);
            self.fundir(otro, t, p, 1.0, None);
        }
        sig
    }
    fn limpio(&mut self) -> Lienzo {
        self.limpios.pop().unwrap_or_else(|| {
            let mut l = Lienzo::nuevo(self.w, self.f0, self.f0 + self.filas);
            l.suc.truncate(self.h);
            l
        })
    }
    fn fundir(&mut self, mut otro: Lienzo, t: &Tramo, p: &Pieza, alfa: f32, rec: Option<&Recorte>) {
        let e = p.efecto.checked_sub(1).map(|i| &t.efectos[i as usize]);
        self.poner_mascara(e, otro.tocado());
        let m = e.and_then(|e| e.mascara.as_ref()).and(self.mascara.as_ref()).map(|(m, l)| (&**m, l));
        self.lz.fundir(&mut otro, e.map_or(Modo::Normal, |e| e.modo), alfa, rec, m);
        self.limpios.push(otro);
    }
    /// Deja pintada en `self.mascara` la de un efecto, si tiene, al menos en la caja `c`.
    fn poner_mascara(&mut self, e: Option<&Efecto>, c: [usize; 4]) {
        let Some(m) = e.and_then(|e| e.mascara.as_ref()) else { return };
        let mut ventana = c;
        if let Some((ya, mut l)) = self.mascara.take() {
            if Arc::ptr_eq(&ya, m) {
                let v = l.ventana;
                if c[0] >= v[0] && c[1] >= v[1] && c[2] <= v[2] && c[3] <= v[3] {
                    self.mascara = Some((ya, l));
                    return;
                }
                // Se usa en más de un sitio: entera.
                ventana = TODO;
            }
            l.limpiar();
            self.limpios.push(l);
        }
        let mut l = self.limpio();
        l.ventana = ventana;
        std::mem::swap(&mut self.lz, &mut l);
        self.pintar(&m.tramo, 0..m.tramo.piezas.len());
        std::mem::swap(&mut self.lz, &mut l);
        self.mascara = Some((m.clone(), l));
    }
    /// Pinta lo acumulado de un path como dice `p`, y lo deja a cero.
    pub fn revelar_pieza(&mut self, ac: &mut Acumulado, t: &Tramo, p: &Pieza) {
        let rec = p.recorte.checked_sub(1).map(|i| &*t.recortes[i as usize]);
        let e = p.efecto.checked_sub(1).map(|i| &t.efectos[i as usize]);
        let (a, b) = (ac.vueltas.caja, ac.fino.caja);
        self.poner_mascara(e, [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
        let m = e.and_then(|e| e.mascara.as_ref()).and(self.mascara.as_ref()).map(|(m, l)| (&**m, l));
        revelar(&mut self.lz, ac, &Tinta::de(t, p), p.tipo == Tipo::RellenoPar, rec, e.map(|e| (e.modo, m)));
    }

    /// Lo mismo con lo acumulado a tamaño de página, que no se toca.
    pub fn revelar_de(&mut self, de: &Acumulado, t: &Tramo, p: &Pieza) {
        let mut ac = std::mem::take(&mut self.ac);
        let paso = self.w + 2;
        ac.vueltas.copiar(&de.vueltas, paso, self.f0, self.h, self.filas);
        ac.fino.copiar(&de.fino, paso, self.f0, self.h, self.filas);
        self.revelar_pieza(&mut ac, t, p);
        self.ac = ac;
    }

    /// Pinta una pieza que no es un grupo, sin mirar su efecto.
    #[inline(always)]
    fn pieza(&mut self, t: &Tramo, p: &Pieza, rec: Option<&Recorte>) {
            match p.tipo {
                Tipo::Grupo | Tipo::Nada => {}
                Tipo::Cajas => {
                    let recorte = self.limites(rec);
                    for c in &t.cajas[p.a as usize..p.b as usize] {
                        self.caja(c, &p.color, recorte, rec);
                    }
                }
                Tipo::Trazo if p.pintura == 0 && t.estilos[p.estilo as usize].tono < 1.0 => self.trazo_tenue(t, p, rec),
                Tipo::Relleno | Tipo::RellenoPar if p.pintura == 0 && p.b == p.a + 1 && self.menudo(t, p, rec) => {}
                _ => {
                    self.acumular(t, p.a, p.b, p.tipo, t.estilos.get(p.estilo as usize));
                    revelar(&mut self.lz, &mut self.ac, &Tinta::de(t, p), p.tipo == Tipo::RellenoPar, rec, None);
                }
            }
    }

    /// Suma los subtrazados `a..b` a los planos, sin revelar nada.
    pub fn acumular(&mut self, t: &Tramo, a: u32, b: u32, tipo: Tipo, estilo: Option<&Estilo>) {
        for i in a..b {
            let (pts, cerrado) = sub(&t.pts, &t.subs, i);
            match (tipo, estilo) {
                (Tipo::Trazo, Some(e)) => self.trazo(pts, cerrado, e),
                _ => self.relleno(pts),
            }
        }
    }
    /// Pasa lo acumulado a `a`, sumándolo a lo que hubiera.
    pub fn volcar(&mut self, a: &mut Acumulado) {
        a.vueltas.sumar(&mut self.ac.vueltas, self.w + 2);
        a.fino.sumar(&mut self.ac.fino, self.w + 2);
    }

    /// Zona pintable, en filas de esta franja.
    fn limites(&self, r: Option<&Recorte>) -> [f32; 4] {
        let c = r.map_or([0, 0, self.w as i32, i32::MAX], |r| r.caja);
        let f = |v: i32| (v - self.f0 as i32).clamp(0, self.h as i32) as f32;
        [c[0] as f32, f(c[1]), c[2] as f32, f(c[3])]
    }

    // ------------------------------------------------------------------------------------ rellenos

    #[inline(always)]
    fn relleno(&mut self, pts: &[[f32; 2]]) {
        if pts.len() < 3 {
            return;
        }
        if pts.len() <= 4 && self.astilla(pts) {
            return;
        }
        let dy = self.f0 as f32;
        let mut a = pts[pts.len() - 1];
        for &b in pts {
            self.arista([a[0], a[1] - dy], [b[0], b[1] - dy]);
            a = b;
        }
    }

    /// Un triángulo o cuadrilátero más estrecho que FINO y más largo que un píxel: va al plano fino.
    #[inline(always)]
    fn astilla(&mut self, p: &[[f32; 2]]) -> bool {
        let v = |a: [f32; 2], b: [f32; 2]| [b[0] - a[0], b[1] - a[1]];
        let cruz = |a: [f32; 2], b: [f32; 2]| a[0] * b[1] - a[1] * b[0];
        let (mut largo2, mut area) = (0f32, 0f32);
        let o = p[0];
        for i in 0..p.len() {
            let d = v(p[i], p[(i + 1) % p.len()]);
            largo2 = largo2.max(d[0] * d[0] + d[1] * d[1]);
            if i > 0 && i + 1 < p.len() {
                area += cruz(v(o, p[i]), v(o, p[i + 1])).abs();
            }
        }
        // `area` es el doble: de ahí sale directamente la altura sobre el lado mayor.
        if !(largo2 > 1.0 && area * area < FINO * FINO * largo2) {
            return false;
        }
        for i in 1..p.len() - 1 {
            self.triangulo_fino(o, p[i], p[i + 1]);
        }
        true
    }
    #[inline(always)]
    fn triangulo_fino(&mut self, a: [f32; 2], b: [f32; 2], c: [f32; 2]) {
        let l = |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]) * (b[0] - a[0]) + (b[1] - a[1]) * (b[1] - a[1]);
        let (ab, bc, ca) = (l(a, b), l(b, c), l(c, a));
        // El lado mayor queda de `a` a `b`, y `c` es el vértice que sobresale.
        let (a, b, c, largo2) = if ab >= bc && ab >= ca {
            (a, b, c, ab)
        } else if bc >= ca {
            (b, c, a, bc)
        } else {
            (c, a, b, ca)
        };
        if largo2 <= 0.0 {
            return;
        }
        let d = [b[0] - a[0], b[1] - a[1]];
        let e = [c[0] - a[0], c[1] - a[1]];
        let (inv, largo) = (1.0 / largo2, largo2.sqrt());
        let alto = (d[0] * e[1] - d[1] * e[0]).abs() / largo;
        let t = ((d[0] * e[0] + d[1] * e[1]) * inv).clamp(0.0, 1.0);
        // El eje pasa por el punto medio de cada sección: de `a` a la mitad de la altura, y de ahí a `b`.
        let m = [(a[0] + d[0] * t + c[0]) * 0.5, (a[1] + d[1] * t + c[1]) * 0.5];
        if t * largo > 1.0 / 16.0 {
            self.aguja(a, m, 0.0, alto);
        }
        if (1.0 - t) * largo > 1.0 / 16.0 {
            self.aguja(m, b, alto, 0.0);
        }
    }

    /// Un segmento cuyo ancho va de `w0` a `w1`, siempre mucho menor que un píxel: reparte su área entre los píxeles
    /// por los que pasa. Avanza de celda en celda por el eje en el que es más largo, y en cada una pisa dos como mucho.
    #[inline(always)]
    fn aguja(&mut self, a: [f32; 2], b: [f32; 2], w0: f32, w1: f32) {
        let f0 = self.f0 as f64;
        let (mut x0, mut y0, mut x1, mut y1) = (a[0] as f64, a[1] as f64 - f0, b[0] as f64, b[1] as f64 - f0);
        let (mut w0, mut w1) = (w0 as f64, w1 as f64);
        let vertical = (y1 - y0).abs() >= (x1 - x0).abs();
        if (vertical && y1 < y0) || (!vertical && x1 < x0) {
            (x0, y0, x1, y1, w0, w1) = (x1, y1, x0, y0, w1, w0);
        }
        // Recorte a la franja.
        let (dx, dy) = (x1 - x0, y1 - y0);
        let (mut t0, mut t1) = (0f64, 1f64);
        for (o, d, lim) in [(x0, dx, self.w as f64), (y0, dy, self.h as f64)] {
            if d != 0.0 {
                let (u, v) = (-o / d, (lim - o) / d);
                t0 = t0.max(u.min(v));
                t1 = t1.min(u.max(v));
            } else if o < 0.0 || o >= lim {
                return;
            }
        }
        if t0 >= t1 {
            return;
        }
        let paso = self.w + 2;
        if self.ac.fino.v.is_empty() {
            self.ac.fino.v = vec![0.0; paso * (self.filas + 1)];
        }
        let (bx0, bx1) = (x0 + dx * t0, x0 + dx * t1);
        let (by0, by1) = (y0 + dy * t0, y0 + dy * t1);
        self.ac.fino.marcar(
            bx0.min(bx1) as usize,
            by0.min(by1) as usize,
            (bx0.max(bx1) as usize + 2).min(self.w),
            (by0.max(by1) as usize + 2).min(self.h),
        );
        // `m` es el eje por el que se avanza y `s` el otro.
        let (m0, dm, s0, ds, pm, ps) = if vertical { (y0, dy, x0, dx, paso, 1) } else { (x0, dx, y0, dy, 1, paso) };
        let (ma, mb) = (m0 + dm * t0, m0 + dm * t1);
        let largo = (dx * dx + dy * dy).sqrt();
        let k = ds / dm; // |k| <= 1
        // Área por unidad de `m`: ancho por la inclinación, que cambia linealmente.
        let q = largo / dm;
        let dw = (w1 - w0) / dm;
        let area = |m: f64| (q * (w0 + (m - m0) * dw)) as f32;
        let (inicio, fin) = (ma as usize, (mb.ceil() as usize).saturating_sub(1).max(ma as usize));
        let n_s = if vertical { self.w } else { self.h };
        let v = &mut self.ac.fino.v[..];
        let inv = if k != 0.0 { (1.0 / k.abs()) as f32 } else { 0.0 };
        let mut celda = |i: usize, ma: f64, mb: f64| {
            let (u, t) = (s0 + (ma - m0) * k, s0 + (mb - m0) * k);
            let (u, t) = if u < t { (u, t) } else { (t, u) };
            let j = (u.max(0.0) as usize).min(n_s - 1);
            let total = espesor(area((ma + mb) * 0.5) * (mb - ma) as f32);
            let dentro = if t <= (j + 1) as f64 { 1.0 } else { (((j + 1) as f64 - u) / (t - u)).clamp(0.0, 1.0) as f32 };
            let p = i * pm + j * ps;
            v[p] += total * dentro;
            v[p + ps] += total * (1.0 - dentro);
        };
        if inicio == fin {
            celda(inicio, ma, mb);
            return;
        }
        celda(inicio, ma, (inicio + 1) as f64);
        celda(fin, fin as f64, mb);
        // Celdas enteras: todo avanza a paso fijo.
        let n = fin - inicio - 1;
        if n == 0 {
            return;
        }
        let m = (inicio + 1) as f64;
        // El extremo menor de cada celda, en coma fija con 32 bits de fracción: el entero y la fracción salen gratis.
        const UNO: f64 = 4294967296.0;
        let s = ((s0 + (m - m0) * k + k.min(0.0)) * UNO) as i64;
        let ks = (k * UNO) as i64;
        let (mut ar, dar) = (area(m + 0.5), (q * dw) as f32);
        // Fracción de la celda que cae antes del siguiente borde. Sin inclinación cae toda.
        let inv = if inv == 0.0 { f32::INFINITY } else { inv * (1.0 / UNO as f32) };
        // Va en línea recta: si los extremos no se salen, nada se sale. El redondeo puede pedir un ajuste mínimo.
        let (tope, total) = ((n_s as i64) << 32, ks * (n as i64 - 1));
        let s = s.max(0).max(-total).min(tope - 1).min(tope - 1 - total);
        assert!(s >= 0 && s < tope && s + total >= 0 && s + total < tope);
        let base = (inicio + 1) * pm;
        assert!(base + (n - 1) * pm + n_s * ps < v.len());
        let (mut s, mut p) = (s as u64, base);
        for _ in 0..n {
            let j = (s >> 32) as usize;
            let dentro = ((!(s as u32)) as f32 * inv).min(1.0);
            let total = espesor(ar);
            let a = total * dentro;
            // j < n_s, y hay una fila y dos columnas de más: lo garantizan los assert.
            unsafe {
                let c = v.as_mut_ptr().add(p + j * ps);
                let (u, w) = (*c + a, *c.add(ps) + (total - a));
                *c = u;
                *c.add(ps) = w;
            }
            p += pm;
            s = s.wrapping_add(ks as u64);
            ar += dar;
        }
    }

    /// Suma una arista, en coordenadas de la franja, al plano de vueltas.
    #[inline(always)]
    fn arista(&mut self, a: [f32; 2], b: [f32; 2]) {
        let (w, h) = (self.w as f32, self.h as f32);
        if a[1] == b[1] || a[1].max(b[1]) <= 0.0 || a[1].min(b[1]) >= h {
            return;
        }
        self.preparar_vueltas();
        let (x0, x1) = (a[0].min(b[0]).clamp(0.0, w), a[0].max(b[0]).clamp(0.0, w));
        let (y0, y1) = (a[1].min(b[1]).max(0.0), a[1].max(b[1]).min(h));
        // A la derecha de la última arista la suma ya es cero, si el path está cerrado.
        self.ac.vueltas.marcar(x0 as usize, y0 as usize, (x1 as usize + 2).min(self.w), (y1.ceil() as usize).min(self.h));
        arista(&mut self.ac.vueltas.v, self.w + 2, w, h, a, b);
    }
    #[inline(always)]
    fn preparar_vueltas(&mut self) {
        if self.ac.vueltas.v.is_empty() {
            self.ac.vueltas.v = vec![0.0; (self.w + 2) * (self.filas + 1)];
        }
    }
    /// Rectángulo recto, en coordenadas de la franja.
    #[inline(always)]
    fn caja_llena(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let (x0, x1) = (x0.max(0.0), x1.min(self.w as f32));
        let (y0, y1) = (y0.max(0.0), y1.min(self.h as f32));
        if !(x0 < x1 && y0 < y1) {
            return;
        }
        let (i0, i1) = (x0 as usize, x1 as usize);
        let (d0, d1) = (x0 - i0 as f32, x1 - i1 as f32);
        let paso = self.w + 2;
        for f in y0 as usize..(y1.ceil() as usize) {
            let alto = y1.min((f + 1) as f32) - y0.max(f as f32);
            let v = &mut self.ac.vueltas.v[f * paso..(f + 1) * paso];
            v[i0] += alto * (1.0 - d0);
            v[i0 + 1] += alto * d0;
            v[i1] -= alto * (1.0 - d1);
            v[i1 + 1] -= alto * d1;
        }
    }

    /// Un único polígono pequeño: se resuelve en un búfer de la pila. Devuelve falso si no es el caso.
    #[inline(always)]
    fn menudo(&mut self, t: &Tramo, p: &Pieza, rec: Option<&Recorte>) -> bool {
        const LADO: usize = 12;
        let (pts, _) = sub(&t.pts, &t.subs, p.a);
        if pts.len() < 3 || pts.len() > 64 {
            return pts.len() < 3;
        }
        let mut c = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for q in pts {
            c = [c[0].min(q[0]), c[1].min(q[1]), c[2].max(q[0]), c[3].max(q[1])];
        }
        let dy = self.f0 as f32;
        let lim = self.limites(rec);
        let (x0, y0) = (c[0].floor(), c[1].floor() - dy);
        let (x1, y1) = (c[2].ceil().max(x0 + 1.0), (c[3] - dy).ceil().max(y0 + 1.0));
        if x1 <= lim[0] || y1 <= lim[1] || x0 >= lim[2] || y0 >= lim[3] {
            return true;
        }
        if x1 - x0 > LADO as f32 || y1 - y0 > LADO as f32 || x0 < lim[0] || y0 < lim[1] || x1 > lim[2] || y1 > lim[3] {
            return false;
        }
        if rec.is_some_and(|r| r.tiene_mascara()) {
            return false;
        }
        let par = p.tipo == Tipo::RellenoPar;
        let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
        let (ix, iy) = (x0 as usize, y0 as usize);
        let y0 = y0 + dy;
        let color = [p.color[0] * p.color[3], p.color[1] * p.color[3], p.color[2] * p.color[3], p.color[3]];
        if w == 1 && h == 1 {
            let mut s = 0.0;
            let mut a = pts[pts.len() - 1];
            for &b in pts {
                s += (a[0] - x0) * (b[1] - y0) - (a[1] - y0) * (b[0] - x0);
                a = b;
            }
            self.punto(ix, iy, &color, cobertura(s * 0.5, par));
            return true;
        }
        let paso = w + 2;
        // Casi todas son de 2 × 2 píxeles como mucho: entonces no se pone a cero la tabla entera.
        let (mut chica, mut grande) = ([0f32; 8], None);
        let v = if w <= 2 && h <= 2 { &mut chica[..] } else { grande.insert([0f32; (LADO + 2) * LADO]) };
        let mut a = pts[pts.len() - 1];
        a = [a[0] - x0, a[1] - y0];
        for &b in pts {
            let b = [b[0] - x0, b[1] - y0];
            if a[1] != b[1] {
                arista(v, paso, w as f32, h as f32, a, b);
            }
            a = b;
        }
        for f in 0..h {
            let mut s = 0.0;
            for i in 0..w {
                s += v[f * paso + i];
                let cob = cobertura(s, par);
                if cob > NADA {
                    self.punto(ix + i, iy + f, &color, cob);
                }
            }
        }
        true
    }
    #[inline(always)]
    fn punto(&mut self, x: usize, f: usize, color: &[f32; 4], cob: f32) {
        self.lz.marcar(f, x, x + 1);
        mezclar(&mut self.lz.px[f * self.w + x], color, cob);
    }

    /// Una caja con opacidad uniforme, directamente sobre el lienzo.
    #[inline(always)]
    fn caja(&mut self, c: &Caja, color: &[f32; 4], lim: [f32; 4], rec: Option<&Recorte>) {
        let dy = self.f0 as f32;
        let (x0, x1) = (c.x0.max(lim[0]), c.x1.min(lim[2]));
        let (y0, y1) = ((c.y0 - dy).max(lim[1]), (c.y1 - dy).min(lim[3]));
        if !(x0 < x1 && y0 < y1) {
            return;
        }
        let a = color[3] * c.cob;
        let color = [color[0], color[1], color[2], 1.0];
        let mascara = rec.filter(|r| r.tiene_mascara());
        for f in y0 as usize..(y1.ceil() as usize) {
            let alto = (y1.min((f + 1) as f32) - y0.max(f as f32)) * a;
            for i in x0 as usize..(x1.ceil() as usize) {
                let mut cob = alto * (x1.min((i + 1) as f32) - x0.max(i as f32));
                if let Some(r) = mascara {
                    cob *= r.tapa().en(i, f + self.f0);
                }
                self.punto(i, f, &color, cob);
            }
        }
    }

    // -------------------------------------------------------------------------------------- trazos

    fn trazo(&mut self, pts: &[[f32; 2]], cerrado: bool, e: &Estilo) {
        let pluma = Pluma::nueva(e);
        let dy = self.f0 as f32;
        if cerrado && pts.len() == 4 && e.junta != 2 && es_rectangulo(pts) {
            if let Some(r) = pluma.radio {
                // Marco exacto: la caja de fuera menos la de dentro.
                let (x0, x1) = (pts[0][0].min(pts[2][0]), pts[0][0].max(pts[2][0]));
                let (y0, y1) = (pts[0][1].min(pts[2][1]) - dy, pts[0][1].max(pts[2][1]) - dy);
                let (ax, ay, bx, by) = (x0 - r, y0 - r, x1 + r, y1 + r);
                if by <= 0.0 || ay >= self.h as f32 || bx <= 0.0 || ax >= self.w as f32 {
                    return;
                }
                if r < 1.0 || e.junta == 0 {
                    self.preparar_vueltas();
                    self.ac.vueltas.marcar(
                        ax.max(0.0) as usize,
                        ay.max(0.0) as usize,
                        (bx as usize + 2).min(self.w),
                        (by.ceil() as usize).min(self.h),
                    );
                    if x1 - x0 <= 2.0 * r || y1 - y0 <= 2.0 * r {
                        self.caja_llena(ax, ay, bx, by);
                    } else {
                        self.caja_llena(ax, ay, bx, y0 + r);
                        self.caja_llena(ax, y1 - r, bx, by);
                        self.caja_llena(ax, y0 + r, x0 + r, y1 - r);
                        self.caja_llena(x1 - r, y0 + r, bx, y1 - r);
                    }
                    return;
                }
            }
        }
        if pluma.maximo * 2.0 < FINO {
            self.trazo_fino(pts, cerrado, e, &pluma);
        } else {
            self.trazo_grueso(pts, cerrado, e, &pluma);
        }
    }

    fn trazo_fino(&mut self, pts: &[[f32; 2]], cerrado: bool, e: &Estilo, pluma: &Pluma) {
        let n = pts.len();
        for i in 0..if cerrado { n } else { n - 1 } {
            let (mut a, mut b) = (pts[i], pts[(i + 1) % n]);
            let d = [b[0] - a[0], b[1] - a[1]];
            let largo = d[0].hypot(d[1]);
            if largo <= 0.0 {
                continue;
            }
            let u = [d[0] / largo, d[1] / largo];
            let ancho = 2.0 * pluma.semiancho([-u[1], u[0]]);
            // Los remates solo alargan; uno redondo tiene el área de un rectángulo de π/8 veces el ancho.
            let cabo = [0.0, PI / 8.0, 0.5][e.tapa.min(2) as usize] * ancho;
            if !cerrado && cabo > 0.0 {
                if i == 0 {
                    a = [a[0] - u[0] * cabo, a[1] - u[1] * cabo];
                }
                if i + 2 == n {
                    b = [b[0] + u[0] * cabo, b[1] + u[1] * cabo];
                }
            }
            self.aguja(a, b, ancho, ancho);
        }
    }

    /// Contorno del trazo, como polígono. Por el lado de dentro de cada esquina se pasa por el vértice: así el área con
    /// signo es siempre la suma de la de cada segmento y la de cada unión, todas positivas.
    fn trazo_grueso(&mut self, pts: &[[f32; 2]], cerrado: bool, e: &Estilo, pluma: &Pluma) {
        let mut p: Vec<[f32; 2]> = Vec::with_capacity(pts.len() + 1);
        for &q in pts {
            if p.last() != Some(&q) {
                p.push(q);
            }
        }
        while cerrado && p.len() > 1 && p.first() == p.last() {
            p.pop();
        }
        let (mut ida, mut vuelta) = (std::mem::take(&mut self.contorno), std::mem::take(&mut self.vuelta));
        ida.clear();
        vuelta.clear();
        let mas = |a: [f32; 2], o: [f32; 2]| [a[0] + o[0], a[1] + o[1]];
        let menos = |a: [f32; 2], o: [f32; 2]| [a[0] - o[0], a[1] - o[1]];
        if p.len() < 2 {
            // Un punto: solo se ve con remates redondos o cuadrados.
            if e.tapa == 1 || cerrado && e.junta == 1 {
                for n in [[1.0, 0.0], [-1.0, 0.0f32]] {
                    ida.push(mas(p[0], pluma.a_pantalla(n)));
                    pluma.arco(n, [-n[0], 0.0], p[0], -PI, &mut ida);
                }
            } else if e.tapa == 2 {
                for n in [[1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0]] {
                    ida.push(mas(p[0], pluma.a_pantalla(n)));
                }
            }
        } else {
            let n = p.len();
            let m = if cerrado { n } else { n - 1 };
            let normal = |i: usize| pluma.normal([p[(i + 1) % n][0] - p[i % n][0], p[(i + 1) % n][1] - p[i % n][1]]);
            let mut n0 = normal(if cerrado { n - 1 } else { 0 });
            for i in 0..m {
                let n1 = normal(i);
                if i > 0 || cerrado {
                    pluma.union(n0, n1, p[i], e, &mut ida, &mut vuelta);
                } else {
                    let o = pluma.a_pantalla(n1);
                    // Remate del principio, del lado de la vuelta al de la ida.
                    pluma.remate([-n1[0], -n1[1]], p[0], e.tapa, &mut ida);
                    ida.push(mas(p[0], o));
                    vuelta.push(menos(p[0], o));
                }
                n0 = n1;
            }
            if !cerrado {
                let o = pluma.a_pantalla(n0);
                ida.push(mas(p[n - 1], o));
                pluma.remate(n0, p[n - 1], e.tapa, &mut ida);
                ida.push(menos(p[n - 1], o));
                ida.extend(vuelta.drain(..).rev());
            } else {
                vuelta.reverse();
            }
        }
        for c in [&ida, &vuelta] {
            if let Some(&u) = c.last() {
                let dy = self.f0 as f32;
                let mut a = [u[0], u[1] - dy];
                for &b in c {
                    let b = [b[0], b[1] - dy];
                    self.arista(a, b);
                    a = b;
                }
            }
        }
        (self.contorno, self.vuelta) = (ida, vuelta);
    }

    /// Guiones que no se distinguen: un tono uniforme. Las franjas anchas se muestrean en el centro de cada píxel, para
    /// que dos contiguas no dejen una costura.
    fn trazo_tenue(&mut self, t: &Tramo, p: &Pieza, rec: Option<&Recorte>) {
        let e = t.estilos[p.estilo as usize];
        // Lo primero, descartar lo que no llega a la franja.
        let radio = e.alcance();
        let (y0, y1) = (self.f0 as f64 - radio, (self.f0 + self.h) as f64 + radio);
        if t.segmentos[e.a as usize..e.b as usize].iter().all(|[a, b]| a[1].max(b[1]) < y0 || a[1].min(b[1]) > y1) {
            return;
        }
        let pluma = Pluma::nueva(&e);
        let color = [p.color[0], p.color[1], p.color[2], p.color[3] * e.tono];
        if pluma.minimo * 2.0 < 1.0 {
            self.acumular(t, p.a, p.b, Tipo::Trazo, Some(&e));
            revelar(&mut self.lz, &mut self.ac, &Tinta { color, pintura: None }, false, rec, None);
            return;
        }
        let pre = [color[0] * color[3], color[1] * color[3], color[2] * color[3], color[3]];
        let lim = self.limites(rec);
        let mascara = rec.filter(|r| r.tiene_mascara());
        let resto = 1.0 - pre[3];
        let (filas0, filas1) = (lim[1] as usize, lim[3] as usize);
        for &[a, b] in &t.segmentos[e.a as usize..e.b as usize] {
            if a == b {
                continue;
            }
            let d = [b[0] - a[0], b[1] - a[1]];
            let o = pluma.a_pantalla(pluma.normal([d[0] as f32, d[1] as f32])).map(|v| v as f64);
            let y = |p: [f64; 2], s: f64| [p[0] + s * o[0], p[1] + s * o[1] - self.f0 as f64];
            let q = [y(a, 1.0), y(b, 1.0), y(b, -1.0), y(a, -1.0)];
            let (arriba, abajo) = q.iter().fold((f64::MAX, f64::MIN), |m, p| (m.0.min(p[1]), m.1.max(p[1])));
            let (f0, f1) = (techo(arriba - 0.5).max(filas0), techo(abajo - 0.5).min(filas1));
            if f0 >= f1 {
                continue;
            }
            // Es convexo: cada lado deja fuera lo que queda a su izquierda o a su derecha, según hacia dónde vaya.
            let gira = o[0] * d[1] - o[1] * d[0] > 0.0;
            let nada = |x: f64| ([x, 0.0], 0.0);
            let (mut izq, mut der) = ([nada(lim[0] as f64); 2], [nada(lim[2] as f64 + 1.0); 2]);
            let (mut i, mut j) = (0, 0);
            for (p, v) in q.into_iter().zip([d, [-o[0], -o[1]], [-d[0], -d[1]], o]) {
                if v[1] == 0.0 {
                    continue;
                }
                let lado = (p, v[0] / v[1]);
                if (v[1] > 0.0) == gira {
                    der[j & 1] = lado;
                    j += 1;
                } else {
                    izq[i & 1] = lado;
                    i += 1;
                }
            }
            let en = |(p, m): ([f64; 2], f64), f: usize| p[0] + (f as f64 + 0.5 - p[1]) * m;
            let mut pintar = |f: usize, i0: usize, i1: usize| {
                if i0 >= i1 {
                    return;
                }
                self.lz.marcar(f, i0, i1);
                let fila = &mut self.lz.px[f * self.w + i0..f * self.w + i1];
                match mascara {
                    None => fila.iter_mut().for_each(|d| (0..4).for_each(|i| d[i] = d[i] * resto + pre[i])),
                    Some(r) => fila.iter_mut().enumerate().for_each(|(i, d)| mezclar(d, &pre, r.tapa().en(i0 + i, f + self.f0))),
                }
            };
            let (x0, x1) = (lim[0] as usize, lim[2] as usize);
            let lados = [izq[0], izq[1], der[0], der[1]];
            if lados.iter().any(|&l| en(l, f0).abs().max(en(l, f1).abs()) > 1e9) {
                // Casi horizontal: se sale de lo que cabe en coma fija.
                for f in f0..f1 {
                    let (a, b) = (en(izq[0], f).max(en(izq[1], f)), en(der[0], f).min(en(der[1], f)));
                    pintar(f, techo(a - 0.5).max(x0), techo(b - 0.5).min(x1));
                }
                continue;
            }
            // En coma fija, de fila en fila solo hay que sumar. El 0.5 y el redondeo hacia arriba ya van en el primer valor.
            const UNO: f64 = 4294967296.0;
            let mut x = lados.map(|l| ((en(l, f0) - 0.5) * UNO).round() as i64 + (UNO as i64 - 1));
            let paso = lados.map(|l| (l.1 * UNO) as i64);
            for f in f0..f1 {
                let (a, b) = (x[0].max(x[1]) >> 32, x[2].min(x[3]) >> 32);
                (0..4).for_each(|k| x[k] += paso[k]);
                pintar(f, (a.max(0) as usize).max(x0), (b.max(0) as usize).min(x1));
            }
        }
    }
}
/// El entero que no es menor que `v`, o cero.
#[inline(always)]
fn techo(v: f64) -> usize {
    let i = v as usize;
    i + ((i as f64) < v) as usize
}

/// La pluma: la imagen de un círculo en la pantalla.
struct Pluma {
    /// Del círculo unidad a la pantalla, y su inversa.
    m: [f32; 4],
    inv: [f32; 4],
    /// Si en la pantalla también es un círculo.
    radio: Option<f32>,
    minimo: f32,
    maximo: f32,
}
impl Pluma {
    fn nueva(e: &Estilo) -> Pluma {
        let r = e.ancho / 2.0;
        let mut m = e.l.map(|v| v * r);
        if e.ancho == 0.0 {
            m = [0.5, 0.0, 0.0, 0.5]; // la línea más fina que se puede ver: un píxel
        }
        // Semiejes de la elipse: los valores singulares.
        let (s, p) = (m.iter().map(|v| v * v).sum::<f64>(), (m[0] * m[3] - m[1] * m[2]).abs());
        let d = (s * s / 4.0 - p * p).max(0.0).sqrt();
        let (maximo, mut minimo) = ((s / 2.0 + d).sqrt(), (s / 2.0 - d).max(0.0).sqrt());
        if minimo < maximo * 1e-4 {
            // Aplastada: se le da un mínimo de grosor para poder invertirla.
            let k = maximo * 1e-4;
            m = [m[0] + k, m[1], m[2], m[3] + k];
            minimo = k;
        }
        let det = m[0] * m[3] - m[1] * m[2];
        let radio = (maximo - minimo <= maximo * 1e-4).then_some(maximo as f32);
        let inv = if det != 0.0 { [m[3] / det, -m[1] / det, -m[2] / det, m[0] / det] } else { [0.0; 4] };
        Pluma { m: m.map(|v| v as f32), inv: inv.map(|v| v as f32), radio, minimo: minimo as f32, maximo: maximo as f32 }
    }
    #[inline(always)]
    fn a_pantalla(&self, v: [f32; 2]) -> [f32; 2] {
        [v[0] * self.m[0] + v[1] * self.m[2], v[0] * self.m[1] + v[1] * self.m[3]]
    }
    /// Cuánto sobresale en la dirección unitaria `n` de la pantalla.
    #[inline(always)]
    fn semiancho(&self, n: [f32; 2]) -> f32 {
        self.radio.unwrap_or_else(|| (n[0] * self.m[0] + n[1] * self.m[1]).hypot(n[0] * self.m[2] + n[1] * self.m[3]))
    }
    /// Normal unitaria, en el espacio del círculo, de un segmento que en pantalla va en la dirección `d`.
    fn normal(&self, d: [f32; 2]) -> [f32; 2] {
        let u = [d[0] * self.inv[0] + d[1] * self.inv[2], d[0] * self.inv[1] + d[1] * self.inv[3]];
        let l = u[0].hypot(u[1]);
        if l > 0.0 { [-u[1] / l, u[0] / l] } else { [0.0, 0.0] }
    }
    /// Puntos intermedios del arco corto de `a` a `b`, sin los extremos. Si son opuestos gira el ángulo `opuestos`.
    fn arco(&self, a: [f32; 2], b: [f32; 2], c: [f32; 2], opuestos: f32, sal: &mut Vec<[f32; 2]>) {
        let (cruz, punto) = (a[0] * b[1] - a[1] * b[0], a[0] * b[0] + a[1] * b[1]);
        let ang = if punto < -0.99999 { opuestos } else { cruz.atan2(punto) };
        // Flecha máxima de 1/20 de píxel.
        let paso = 2.0 * (1.0 - (0.05 / self.maximo).min(1.0)).acos();
        let n = (ang.abs() / paso).ceil().clamp(1.0, 200.0);
        for i in 1..n as usize {
            let (s, k) = (ang * i as f32 / n).sin_cos();
            let o = self.a_pantalla([a[0] * k - a[1] * s, a[0] * s + a[1] * k]);
            sal.push([c[0] + o[0], c[1] + o[1]]);
        }
    }
    /// Remate de un extremo: de la normal `n` a su opuesta, por fuera.
    fn remate(&self, n: [f32; 2], c: [f32; 2], tapa: u8, sal: &mut Vec<[f32; 2]>) {
        match tapa {
            1 => self.arco(n, [-n[0], -n[1]], c, -PI, sal),
            2 => {
                let fuera = [n[1], -n[0]]; // la dirección del segmento
                for s in [1.0, -1.0] {
                    let o = self.a_pantalla([fuera[0] + s * n[0], fuera[1] + s * n[1]]);
                    sal.push([c[0] + o[0], c[1] + o[1]]);
                }
            }
            _ => {}
        }
    }
    /// Une los dos lados de un vértice entre segmentos de normales `n0` y `n1`.
    fn union(&self, n0: [f32; 2], n1: [f32; 2], c: [f32; 2], e: &Estilo, ida: &mut Vec<[f32; 2]>, vuelta: &mut Vec<[f32; 2]>) {
        let (cruz, punto) = (n0[0] * n1[1] - n0[1] * n1[0], n0[0] * n1[0] + n0[1] * n1[1]);
        // Por fuera va el lado del que se aparta el giro. El otro pasa por el vértice.
        let s = if cruz <= 0.0 { 1.0 } else { -1.0 };
        let (fuera, dentro) = if cruz <= 0.0 { (ida, vuelta) } else { (vuelta, ida) };
        let pt = |n: [f32; 2], s: f32| {
            let o = self.a_pantalla(n);
            [c[0] + s * o[0], c[1] + s * o[1]]
        };
        dentro.extend([pt(n0, -s), c, pt(n1, -s)]);
        fuera.push(pt(n0, s));
        // 1 / cos(mitad del giro) es lo que sobresale el inglete, en radios.
        let k = 1.0 + punto;
        let inglete = e.junta == 0 && 2.0 <= (e.inglete * e.inglete) as f32 * k;
        if punto > 0.98 || inglete {
            fuera.push(pt([(n0[0] + n1[0]) / k, (n0[1] + n1[1]) / k], s));
        } else if e.junta == 1 {
            let (a, b) = ([s * n0[0], s * n0[1]], [s * n1[0], s * n1[1]]);
            self.arco(a, b, c, -PI * s, fuera);
        }
        fuera.push(pt(n1, s));
    }
}

// ---------------------------------------------------------------------------------------- revelado

/// Espesor óptico de una cobertura: -ln(1 - a).
#[inline(always)]
fn espesor(a: f32) -> f32 {
    a * (1.0 + a * (0.5 + a * (1.0 / 3.0 + a * 0.25)))
}
/// 1 - exp(-d), sin saltos para que se pueda vectorizar.
#[inline(always)]
fn opacidad(d: f32) -> f32 {
    let x = (d * (1.0 / 16.0)).min(1.0);
    let e = 1.0 - x * (1.0 - x * (0.5 - x * (1.0 / 6.0 - x * (1.0 / 24.0 - x * (1.0 / 120.0)))));
    let e = e * e;
    let e = e * e;
    let e = e * e;
    1.0 - e * e
}
/// De número medio de vueltas a cobertura.
#[inline(always)]
pub fn cobertura(s: f32, par: bool) -> f32 {
    let s = s.abs();
    if par {
        let r = s - 2.0 * (s * 0.5) as i32 as f32;
        if r > 1.0 { 2.0 - r } else { r }
    } else {
        s.min(1.0)
    }
}
#[inline(always)]
fn mezclar(d: &mut [f32; 4], color: &[f32; 4], cob: f32) {
    let k = 1.0 - color[3] * cob;
    for i in 0..4 {
        d[i] = d[i] * k + color[i] * cob;
    }
}

pub fn luminosidad(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}
/// Funde una fila premultiplicada con lo que hay debajo (ISO 32000-2, 11.3.6).
fn mezclar_fila(modo: Modo, d: &mut [[f32; 4]], s: &[[f32; 4]]) {
    use Modo::*;
    // En estos el color no hace falta separarlo de la opacidad.
    #[inline(always)]
    fn directo(d: &mut [[f32; 4]], s: &[[f32; 4]], f: impl Fn(f32, f32, f32, f32) -> f32) {
        for (d, s) in d.iter_mut().zip(s) {
            let (ab, a) = (d[3], s[3]);
            for i in 0..3 {
                d[i] = (1.0 - a) * d[i] + (1.0 - ab) * s[i] + f(d[i], s[i], ab, a);
            }
            d[3] = ab + a - ab * a;
        }
    }
    #[inline(always)]
    fn general(d: &mut [[f32; 4]], s: &[[f32; 4]], f: impl Fn([f32; 3], [f32; 3]) -> [f32; 3]) {
        for (d, s) in d.iter_mut().zip(s) {
            let (ab, a) = (d[3], s[3]);
            let k = ab * a;
            let (ib, is) = if k > 0.0 { (1.0 / ab, 1.0 / a) } else { (0.0, 0.0) };
            let c = f([d[0] * ib, d[1] * ib, d[2] * ib], [s[0] * is, s[1] * is, s[2] * is]);
            for i in 0..3 {
                d[i] = (1.0 - a) * d[i] + (1.0 - ab) * s[i] + k * c[i];
            }
            d[3] = ab + a - k;
        }
    }
    #[inline(always)]
    fn cada(f: impl Fn(f32, f32) -> f32) -> impl Fn([f32; 3], [f32; 3]) -> [f32; 3] {
        move |b, s| [f(b[0], s[0]), f(b[1], s[1]), f(b[2], s[2])]
    }
    let duro = |b: f32, s: f32| if s <= 0.5 { b * 2.0 * s } else { b + (2.0 * s - 1.0) - b * (2.0 * s - 1.0) };
    match modo {
        Normal => encima(d, s),
        Suma => d.iter_mut().zip(s).for_each(|(d, s)| (0..4).for_each(|i| d[i] = (d[i] + s[i]).min(1.0))),
        Multiply => directo(d, s, |b, s, _, _| b * s),
        Screen => directo(d, s, |b, s, ab, a| b * a + s * ab - b * s),
        Difference => directo(d, s, |b, s, ab, a| (b * a - s * ab).abs()),
        Exclusion => directo(d, s, |b, s, ab, a| b * a + s * ab - 2.0 * b * s),
        Darken => directo(d, s, |b, s, ab, a| (b * a).min(s * ab)),
        Lighten => directo(d, s, |b, s, ab, a| (b * a).max(s * ab)),
        Overlay => general(d, s, cada(|b, s| duro(s, b))),
        HardLight => general(d, s, cada(duro)),
        ColorDodge => general(d, s, cada(|b, s| if b <= 0.0 { 0.0 } else if b >= 1.0 - s { 1.0 } else { b / (1.0 - s) })),
        ColorBurn => general(d, s, cada(|b, s| if b >= 1.0 { 1.0 } else if 1.0 - b >= s { 0.0 } else { 1.0 - (1.0 - b) / s })),
        SoftLight => general(d, s, cada(|b, s| {
            if s <= 0.5 {
                return b - (1.0 - 2.0 * s) * b * (1.0 - b);
            }
            let x = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
            b + (2.0 * s - 1.0) * (x - b)
        })),
        Hue => general(d, s, |b, s| con_luminosidad(con_saturacion(s, saturacion(b)), luminosidad(b))),
        Saturation => general(d, s, |b, s| con_luminosidad(con_saturacion(b, saturacion(s)), luminosidad(b))),
        Color => general(d, s, |b, s| con_luminosidad(s, luminosidad(b))),
        Luminosity => general(d, s, |b, s| con_luminosidad(b, luminosidad(s))),
    }
}
#[inline(always)]
fn saturacion(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}
#[inline(always)]
fn con_saturacion(c: [f32; 3], s: f32) -> [f32; 3] {
    let min = c[0].min(c[1]).min(c[2]);
    let rango = saturacion(c);
    let k = if rango > 0.0 { s / rango } else { 0.0 };
    c.map(|v| (v - min) * k)
}
#[inline(always)]
fn con_luminosidad(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - luminosidad(c);
    let c = c.map(|v| v + d);
    // Lo que se sale se acerca al gris de la misma luminosidad.
    let (min, max) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    let a = if min < 0.0 { l / (l - min) } else { 1.0 };
    let b = if max > 1.0 { (1.0 - l) / (max - l) } else { 1.0 };
    let k = a.min(b);
    c.map(|v| l + (v - l) * k)
}

/// Con qué se pinta: un color sin premultiplicar o, si hay pintura, su opacidad.
pub struct Tinta<'a> {
    pub color: [f32; 4],
    pub pintura: Option<&'a Pintura>,
}
impl Tinta<'_> {
    pub fn de<'a>(t: &'a Tramo, p: &Pieza) -> Tinta<'a> {
        let tono = if p.tipo == Tipo::Trazo { t.estilos[p.estilo as usize].tono } else { 1.0 };
        let c = p.color;
        Tinta { color: [c[0], c[1], c[2], c[3] * tono], pintura: p.pintura.checked_sub(1).map(|i| &*t.pinturas[i as usize]) }
    }
}

/// Cobertura de una fila a partir de su área con signo, que queda a cero.
#[inline(always)]
pub fn integrar(v: &mut [f32], cob: &mut [f32], f: impl Fn(f32) -> f32) {
    let mut s = 0.0;
    // Entre borde y borde no cambia: casi siempre es media fila o más.
    for (v, d) in v.chunks_mut(8).zip(cob.chunks_mut(8)) {
        if v.iter().all(|v| v.to_bits() == 0) {
            d.fill(f(s));
            continue;
        }
        for (v, d) in v.iter_mut().zip(d) {
            s += std::mem::take(v);
            *d = f(s);
        }
    }
}

/// Pinta lo acumulado y deja los planos a cero. Con un modo de mezcla, y quizá una máscara, lo funde con lo que hay.
pub fn revelar(lz: &mut Lienzo, ac: &mut Acumulado, tinta: &Tinta, par: bool, rec: Option<&Recorte>, efecto: Option<(Modo, Option<(&Mascara, &Lienzo)>)>) {
    let (a, b) = (ac.vueltas.caja, ac.fino.caja);
    let c = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
    let (hay_v, hay_f) = (!ac.vueltas.vacio(), !ac.fino.vacio());
    (ac.vueltas.caja, ac.fino.caja) = (VACIA, VACIA);
    if c[0] >= c[2] {
        return;
    }
    let paso = lz.w + 2;
    let c0 = tinta.color;
    let color = [c0[0] * c0[3], c0[1] * c0[3], c0[2] * c0[3], c0[3]];
    let lector = tinta.pintura.map(|p| p.lector(lz.w, [c0[0], c0[1], c0[2]]));
    let r = rec.map_or([0, 0, i32::MAX, i32::MAX], |r| r.caja);
    let v = lz.ventana;
    let (rx0, rx1) = ((r[0].max(0) as usize).max(c[0]).max(v[0]), (r[2].max(0) as usize).min(c[2]).min(v[2]));
    let tapa = rec.filter(|r| r.tiene_mascara()).map(|r| r.tapa());
    let n = c[2] - c[0];
    let (cob, colores) = (&mut ac.cob, &mut ac.colores);
    cob.resize(n, 0.0);
    for f in c[1]..c[3] {
        let y = f + lz.f0;
        let cob = &mut cob[..n];
        if hay_v {
            let fila = &mut ac.vueltas.v[f * paso + c[0]..f * paso + c[2] + 2];
            if par {
                integrar(&mut fila[..n], cob, |s| cobertura(s, true));
            } else {
                integrar(&mut fila[..n], cob, |s| cobertura(s, false));
            }
            fila[n..].fill(0.0);
        } else {
            cob.fill(0.0);
        }
        if hay_f {
            let fila = &mut ac.fino.v[f * paso + c[0]..f * paso + c[2]];
            for (d, v) in cob.iter_mut().zip(fila.iter()) {
                *d = 1.0 - (1.0 - *d) * (1.0 - opacidad(*v));
            }
            fila.fill(0.0);
        }
        if (y as i32) < r[1] || y as i32 >= r[3] || f < v[1] || f >= v[3] || rx0 >= rx1 {
            continue;
        }
        let cob = &mut cob[rx0 - c[0]..rx1 - c[0]];
        if let Some(t) = tapa {
            t.aplicar(y, rx0, cob);
        }
        // Solo lo que de verdad se toca: en la mayoría de las filas es un trozo.
        let Some(a) = cob.iter().position(|&v| v > NADA) else { continue };
        let b = cob.iter().rposition(|&v| v > NADA).unwrap() + 1;
        let cob = &cob[a..b];
        let x0 = rx0 + a;
        lz.marcar(f, x0, rx0 + b);
        let fila = f * lz.w + x0..f * lz.w + rx0 + b;
        let d = &mut lz.px[fila.clone()];
        if lector.is_none() && efecto.is_none() {
            d.iter_mut().zip(cob).for_each(|(d, &v)| mezclar(d, &color, v));
            continue;
        }
        if colores.len() < b - a {
            colores.resize(b - a, [0.0; 4]);
        }
        let s = &mut colores[..b - a];
        match &lector {
            Some(l) => {
                l.fila(x0, y, s);
                if efecto.is_none() {
                    d.iter_mut().zip(cob).zip(&*s).for_each(|((d, &v), s)| mezclar(d, s, v * c0[3]));
                    continue;
                }
                s.iter_mut().zip(cob).for_each(|(s, &v)| *s = s.map(|s| s * (v * c0[3])));
            }
            None => s.iter_mut().zip(cob).for_each(|(s, &v)| *s = color.map(|c| c * v)),
        }
        if let Some((modo, mascara)) = efecto {
            atenuar(s, 1.0, mascara.map(|(m, l)| (m, &l.px[fila])));
            mezclar_fila(modo, d, s);
        }
    }
}

/// Suma a `v` (filas de `paso` valores) el área con signo que deja a su derecha la arista de `a` a `b`.
/// Lo que se sale por los lados se proyecta sobre el borde.
#[inline(always)]
pub fn arista(v: &mut [f32], paso: usize, w: f32, h: f32, a: [f32; 2], b: [f32; 2]) {
    if a[0].min(b[0]) >= 0.0 && a[0].max(b[0]) <= w {
        arista_dentro(v, paso, h, a, b);
    } else {
        arista_fuera(v, paso, w, h, a, b);
    }
}
#[cold]
fn arista_fuera(v: &mut [f32], paso: usize, w: f32, h: f32, a: [f32; 2], b: [f32; 2]) {
    // Se parte donde cruza x = 0 y x = w.
    let mut t = [0.0, 1.0, 1.0, 1.0f32];
    let mut n = 1;
    for lim in [0.0, w] {
        let q = (lim - a[0]) / (b[0] - a[0]);
        if q > 0.0 && q < 1.0 {
            t[n] = q;
            n += 1;
        }
    }
    if n == 3 && t[1] > t[2] {
        t.swap(1, 2);
    }
    let en = |t: f32| if t >= 1.0 { b } else { [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t] };
    let mut p = a;
    for i in 1..=n {
        let q = en(if i == n { 1.0 } else { t[i] });
        arista_dentro(v, paso, h, [p[0].clamp(0.0, w), p[1]], [q[0].clamp(0.0, w), q[1]]);
        p = q;
    }
}
#[inline(always)]
fn arista_dentro(v: &mut [f32], paso: usize, h: f32, a: [f32; 2], b: [f32; 2]) {
    let (signo, a, b) = if a[1] < b[1] { (1.0, a, b) } else { (-1.0, b, a) };
    if a[1] == b[1] {
        return;
    }
    let m = (b[0] - a[0]) / (b[1] - a[1]);
    let (mut x, y0, y1) = (a[0], a[1].max(0.0), b[1].min(h));
    if a[1] < 0.0 {
        x -= a[1] * m;
    }
    if y0 >= y1 {
        return;
    }
    // El redondeo no debe sacar la arista de entre sus extremos.
    let (menor, mayor) = (a[0].min(b[0]), a[0].max(b[0]));
    for f in y0 as usize..(y1.ceil() as usize) {
        let dy = y1.min((f + 1) as f32) - y0.max(f as f32);
        let sig = (x + m * dy).clamp(menor, mayor);
        let d = dy * signo;
        let (xa, xb) = if x < sig { (x, sig) } else { (sig, x) };
        let i = xa as usize;
        let i1 = xb.ceil() as usize;
        let fila = &mut v[f * paso..(f + 1) * paso];
        if i1 <= i + 1 {
            let k = 0.5 * (xa + xb) - i as f32;
            fila[i] += d * (1.0 - k);
            fila[i + 1] += d * k;
        } else {
            let s = 1.0 / (xb - xa);
            let x0f = xa - i as f32;
            let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
            let x1f = xb - i1 as f32 + 1.0;
            let am = 0.5 * s * x1f * x1f;
            fila[i] += d * a0;
            if i1 == i + 2 {
                fila[i + 1] += d * (1.0 - a0 - am);
            } else {
                let a1 = s * (1.5 - x0f);
                fila[i + 1] += d * (a1 - a0);
                for c in &mut fila[i + 2..i1 - 1] {
                    *c += d * s;
                }
                let a2 = a1 + (i1 - i - 3) as f32 * s;
                fila[i1 - 1] += d * (1.0 - a2 - am);
            }
            fila[i1] += d * am;
        }
        x = sig;
    }
}
