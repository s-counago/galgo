//! El descompresor contra zlib-like de referencia: flujos de todo tipo, zonas diminutas y entrada corrupta.
use galgo::flujo::{descomprimir, Config, Destino, Fichero, Tabla};
use std::sync::Mutex;

struct Todo(Mutex<Vec<u8>>);
impl Destino for Todo {
    fn recibir(&self, pos: u64, d: &[u16], t: &Tabla) {
        let mut v = self.0.lock().unwrap();
        let fin = pos as usize + d.len();
        if v.len() < fin {
            v.resize(fin, 0);
        }
        for (o, &s) in v[pos as usize..fin].iter_mut().zip(d) {
            *o = t[s as usize];
        }
    }
}

fn azar(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

fn datos(clase: u32, n: usize) -> Vec<u8> {
    let mut s = 0x9E3779B97F4A7C15u64 + clase as u64;
    let mut v: Vec<u8> = Vec::with_capacity(n);
    while v.len() < n {
        match clase {
            0 => v.push(azar(&mut s) as u8),                                   // incompresible: bloques almacenados
            1 => v.extend([0u8; 1000]),                                        // una sola racha
            2 => v.extend(format!("{}.{:04} ", azar(&mut s) % 14400, azar(&mut s) % 10000).bytes()),
            3 => v.extend([((v.len() >> 12) as u8).wrapping_add((azar(&mut s) & 3) as u8); 3]), // como el gigapíxel
            _ => {
                // mezcla de rachas, ruido y copias lejanas
                let r = azar(&mut s);
                let k = (r >> 8) as usize % 3000;
                match r % 3 {
                    0 => v.extend((0..k).map(|_| azar(&mut s) as u8)),
                    1 => v.extend(std::iter::repeat(r as u8).take(k)),
                    _ if v.len() > 40000 => {
                        let a = v.len() - 1 - (r >> 20) as usize % 32000;
                        for i in 0..k {
                            v.push(v[a + i]);
                        }
                    }
                    _ => v.push(1),
                }
            }
        }
    }
    v.truncate(n);
    v
}

fn fichero(nombre: &str, z: &[u8]) -> Fichero {
    let p = std::env::temp_dir().join(format!("galgo_{}_{nombre}", std::process::id()));
    std::fs::write(&p, z).unwrap();
    Fichero::abrir(p).unwrap()
}

#[test]
fn igual_que_el_original() {
    for clase in 0..5 {
        for nivel in [0u8, 1, 6, 9] {
            let d = datos(clase, 3_000_000);
            let z = miniz_oxide::deflate::compress_to_vec_zlib(&d, nivel);
            let f = fichero(&format!("{clase}_{nivel}"), &z);
            for (hilos, zona) in [(1, 1 << 20), (7, 4096), (4, 20_000), (12, 100_000)] {
                let s = Todo(Mutex::new(Vec::new()));
                let r = descomprimir(&f, 0, z.len() as u64, Config { hilos, zona, espera: 3 }, &s).unwrap();
                assert_eq!(r.bytes as usize, d.len(), "clase {clase} nivel {nivel} hilos {hilos} zona {zona}");
                assert!(*s.0.lock().unwrap() == d, "clase {clase} nivel {nivel} hilos {hilos} zona {zona}");
            }
        }
    }
}

#[test]
fn lo_corrupto_no_cuelga() {
    let z = miniz_oxide::deflate::compress_to_vec_zlib(&datos(4, 400_000), 6);
    let mut s = 77u64;
    for i in 0..300 {
        let mut m = z.clone();
        if i % 2 == 0 {
            m.truncate(azar(&mut s) as usize % z.len());
        }
        for _ in 0..1 + azar(&mut s) % 4 {
            if !m.is_empty() {
                let k = azar(&mut s) as usize % m.len();
                m[k] ^= 1 << (azar(&mut s) % 8);
            }
        }
        let f = fichero("roto", &m);
        let s = Todo(Mutex::new(Vec::new()));
        let _ = descomprimir(&f, 0, m.len() as u64, Config { hilos: 4, zona: 8192, espera: 2 }, &s);
    }
}

/// La entrada llega a trozos pequeños: las cabeceras y los símbolos caen en todas las fronteras posibles.
#[test]
fn entrada_por_entregas() {
    use galgo::inflar::*;
    let d = datos(2, 4_000_000);
    let z = miniz_oxide::deflate::compress_to_vec_zlib(&d, 1);
    let mut ent = z.clone();
    ent.resize(z.len() + RELLENO, 0);
    for paso in [97usize, 211, 1009] {
        let mut sal = vec![0u16; VENTANA + d.len() + COLA];
        let mut inf = Inflador::en(16);
        let (mut o, mut n) = (VENTANA, 0);
        loop {
            n = (n + paso).min(z.len());
            let reserva = if n + RESERVA <= z.len() { RESERVA } else { n = z.len(); 0 };
            let p = sal.as_mut_ptr();
            let r = unsafe {
                let mut q = p.add(o);
                let r = inf.decodificar(ent.as_ptr(), n, reserva, &mut q, p.add(VENTANA + d.len()), p, u64::MAX);
                o = q.offset_from(p) as usize;
                r
            };
            match r {
                Parada::Entrada if reserva > 0 => continue,
                Parada::Lleno | Parada::Fin => break,
                r => panic!("{r:?} con {n} de {} bytes", z.len()),
            }
        }
        assert!(sal[VENTANA..o].iter().zip(&d).all(|(&a, &b)| a == b as u16) && o == VENTANA + d.len());
    }
}

/// La salida, repartida en búferes de cualquier tamaño: sale lo mismo y nadie escribe más allá de `COLA`.
#[test]
fn bufers_encadenados() {
    use galgo::inflar::*;
    const TESTIGO: u16 = 0x7E57;
    for clase in 0..5 {
        for nivel in [0u8, 1, 6] {
            let d = datos(clase, 600_000);
            let z = miniz_oxide::deflate::compress_to_vec_zlib(&d, nivel);
            let mut ent = z.clone();
            ent.resize(z.len() + RELLENO, 0);
            for caben in [1usize, 300, 5_003, 40_000] {
                // Con uno solo se copia la ventana entera por cada símbolo: basta con el comienzo.
                let total = if caben == 1 { 3_000 } else { d.len() };
                let mut inf = Inflador::en(16);
                let mut sal = vec![TESTIGO; VENTANA + caben + COLA + 64];
                let mut hecho = 0;
                while hecho < total {
                    let base = sal.as_mut_ptr();
                    let (parada, n) = unsafe {
                        let mut c = Carril { z: &mut inf, ent: ent.as_ptr(), n: z.len(), base, out: base.add(VENTANA), lim: base.add(VENTANA + caben) };
                        let p = decodificar_bloques(&mut c, 0, u64::MAX);
                        (p, c.out.offset_from(base) as usize - VENTANA)
                    };
                    let quien = format!("clase {clase} nivel {nivel} caben {caben} hecho {hecho}");
                    assert!(sal[VENTANA + caben + COLA..].iter().all(|&x| x == TESTIGO), "{quien}");
                    assert!(sal[VENTANA..VENTANA + n].iter().zip(&d[hecho..]).all(|(&a, &b)| a == b as u16), "{quien}");
                    hecho += n;
                    match parada {
                        Parada::Lleno => sal.copy_within(n..n + VENTANA, 0),
                        Parada::Fin => break,
                        p => panic!("{p:?} {quien}"),
                    }
                }
                assert!(hecho >= total && hecho <= d.len());
            }
        }
    }
}

/// Si quien recibe entra en pánico, los demás hilos no se quedan esperando.
#[test]
fn un_panico_no_cuelga() {
    struct Malo(u64, std::sync::atomic::AtomicBool);
    impl Destino for Malo {
        fn recibir(&self, pos: u64, d: &[u16], _: &Tabla) {
            if self.0 == 0 && pos + d.len() as u64 > 1_000_000 {
                panic!("a propósito");
            }
            self.1.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        fn pendiente(&self) -> bool {
            self.0 == 1 && self.1.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn trabajar(&self) {
            panic!("a propósito");
        }
    }
    let z = miniz_oxide::deflate::compress_to_vec_zlib(&datos(2, 3_000_000), 6);
    let f = fichero("panico", &z);
    for (cual, hilos) in [(0, 1), (0, 4), (1, 1), (1, 4)] {
        let d = Malo(cual, false.into());
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            descomprimir(&f, 0, z.len() as u64, Config { hilos, zona: 20_000, espera: 1 }, &d).is_ok()
        }));
        assert!(r.is_err());
    }
}

/// De una vez y en memoria, con la ventana conocida: lo mismo que miniz_oxide, también con la entrada corrupta.
#[test]
fn en_memoria_como_miniz() {
    use galgo::inflar::{inflar_zlib, Inflador, RELLENO};
    use miniz_oxide::inflate::decompress_to_vec_with_limit;
    let mut z = Inflador::en(0);
    let mut inflar = |m: &[u8]| {
        let mut e = m.to_vec();
        e.resize(m.len() + RELLENO, 0);
        inflar_zlib(&e, &mut z, 1 << 22)
    };
    let (mut s, mut iguales) = (99u64, 0);
    for clase in 0..5 {
        for nivel in [0u8, 1, 6, 9] {
            let d = datos(clase, 1_000_000);
            assert!(inflar(&miniz_oxide::deflate::compress_to_vec_zlib(&d, nivel)).unwrap() == d, "clase {clase} nivel {nivel}");
            let bueno = miniz_oxide::deflate::compress_to_vec_zlib(&d[..20_000], nivel);
            for _ in 0..300 {
                let mut m = bueno.clone();
                for _ in 0..1 + azar(&mut s) % 3 {
                    let k = 2 + azar(&mut s) as usize % (m.len() - 2);
                    m[k] ^= 1 << (azar(&mut s) % 8);
                }
                // Sin la cabecera zlib, porque Galgo no comprueba el Adler-32.
                let suyo = decompress_to_vec_with_limit(&m[2..], 1 << 22).ok();
                let mio = inflar(&m);
                // Galgo admite códigos incompletos que miniz rechaza, pero no al revés.
                if suyo.is_some() {
                    assert!(mio == suyo, "clase {clase} nivel {nivel}");
                    iguales += 1;
                }
            }
        }
    }
    assert!(iguales > 1000, "{iguales}");
}
