//! Banco de un solo hilo: MB/s de entrada y de salida del núcleo con marcadores, de uno en uno y de dos en dos.
//!   banco_nucleo FICHERO [ZONA_KB]
use galgo::inflar::*;
use std::time::Instant;

struct Zona {
    ent: Vec<u8>,
    z: Box<Inflador>,
    sal: Vec<u16>,
    n: usize,
    acabada: bool,
}
impl Zona {
    fn nueva(e: &[u8], zona: usize) -> Zona {
        let mut ent = e.to_vec();
        ent.resize(e.len() + RELLENO, 0);
        let bit = buscar_bloque(&ent, 0, zona as u64 * 8).unwrap();
        let mut sal = vec![0u16; VENTANA + zona * 12 + COLA];
        for (i, x) in sal[..VENTANA].iter_mut().enumerate() {
            *x = 0x8000 | i as u16;
        }
        Zona { ent, z: Box::new(Inflador::en(bit)), sal, n: 0, acabada: false }
    }
    fn carril(&mut self) -> Carril<'_, u16> {
        let fin = self.sal.len() - COLA;
        let p = self.sal.as_mut_ptr();
        Carril { z: &mut self.z, ent: self.ent.as_ptr(), n: self.ent.len() - RELLENO - RESERVA, base: p, out: unsafe { p.add(VENTANA + self.n) }, lim: unsafe { p.add(fin) } }
    }
    /// El camino normal, hasta la siguiente frontera de bloque.
    fn normal(&mut self, meta: u64) {
        let fin = self.sal.len() - COLA;
        let p = self.sal.as_mut_ptr();
        unsafe {
            let mut o = p.add(VENTANA + self.n);
            let r = self.z.decodificar(self.ent.as_ptr(), self.ent.len() - RELLENO - RESERVA, RESERVA, &mut o, p.add(fin), p, meta);
            self.n = o.offset_from(p) as usize - VENTANA;
            assert!(r != Parada::Error);
            self.acabada |= r != Parada::Bloque;
        }
    }
    fn abrir(&mut self) {
        unsafe { self.z.abrir_bloque(self.ent.as_ptr(), self.ent.len() - RELLENO - RESERVA, RESERVA, u64::MAX) };
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let zona = a.get(2).map_or(512, |z| z.parse().unwrap()) * 1024;
    let f = std::fs::read(&a[1]).unwrap();
    let k = f.len() / 3;
    let nuevas = || -> Vec<Zona> { (0..32).map(|i| Zona::nueva(&f[k + i * zona..k + (i + 1) * zona], zona)).collect() };
    let n = |v: &[Zona]| v.iter().map(|z| z.n).sum::<usize>() as f64;
    for _ in 0..3 {
        let mut v = nuevas();
        let t = Instant::now();
        for z in &mut v {
            z.normal(u64::MAX);
        }
        let (t0, n0) = (t.elapsed().as_secs_f64(), n(&v));
        let mut v1 = nuevas();
        let t = Instant::now();
        for z in &mut v1 {
            while !z.acabada {
                z.abrir();
                let mut c = z.carril();
                unsafe { decodificar_uno(&mut c) };
                let o = c.out;
                z.n = unsafe { o.offset_from(z.sal.as_ptr()) } as usize - VENTANA;
                z.normal(0);
            }
        }
        let t1 = t.elapsed().as_secs_f64();
        let mut v2 = nuevas();
        let t = Instant::now();
        for p in v2.chunks_mut(2) {
            let (x, y) = p.split_at_mut(1);
            let (x, y) = (&mut x[0], &mut y[0]);
            while !x.acabada && !y.acabada {
                x.abrir();
                y.abrir();
                let (mut cx, mut cy) = (x.carril(), y.carril());
                let ok = unsafe { decodificar_dos(&mut cx, &mut cy) };
                let (ox, oy) = (cx.out, cy.out);
                x.n = unsafe { ox.offset_from(x.sal.as_ptr()) } as usize - VENTANA;
                y.n = unsafe { oy.offset_from(y.sal.as_ptr()) } as usize - VENTANA;
                if !ok || x.z.en_fin_de_bloque(&x.ent) {
                    x.normal(0);
                }
                if !ok || y.z.en_fin_de_bloque(&y.ent) {
                    y.normal(0);
                }
            }
            for z in [x, y] {
                if !z.acabada {
                    z.normal(u64::MAX);
                }
            }
        }
        let t2 = t.elapsed().as_secs_f64();
        assert_eq!((n(&v1), n(&v2)), (n0, n0));
        for i in 0..v.len() {
            assert!(v[i].sal[..VENTANA + v[i].n] == v1[i].sal[..VENTANA + v[i].n] && v[i].sal[..VENTANA + v[i].n] == v2[i].sal[..VENTANA + v[i].n]);
        }
        println!("salida MB/s: normal {:.0}, rapido {:.0}, de dos en dos {:.0}", n0 / t0 / 1e6, n0 / t1 / 1e6, n0 / t2 / 1e6);
    }
}
