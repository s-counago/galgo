//! Reparto de tareas independientes.
//!
//! Los hilos se arrancan la primera vez y se quedan: en una página pequeña, crearlos en cada reparto costaría más que
//! dibujarla. Un reparto puede hacerse desde dentro de otro: lo atienden los hilos que estén libres, y si no hay ninguno
//! lo hace entero quien lo pide.
use std::any::Any;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard};

/// Los núcleos que hay, o los que diga `GALGO_HILOS`, para hacer pruebas.
pub fn nucleos() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        let n = std::env::var("GALGO_HILOS").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0);
        n.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
    })
}

/// Un reparto en marcha.
struct Encargo {
    id: u64,
    /// Lo que tiene que ejecutar cada hilo que se apunte. Vale hasta que quien lo encargó lo retira.
    f: *const (dyn Fn() + Sync),
    /// Hilos que aún se pueden apuntar, y los que están dentro.
    caben: usize,
    dentro: usize,
    fallo: Option<Box<dyn Any + Send>>,
}
// El puntero solo se usa mientras quien lo encargó espera, y apunta a algo `Sync`.
unsafe impl Send for Encargo {}

struct Grupo {
    encargos: Vec<Encargo>,
    siguiente: u64,
    hilos: usize,
}
static GRUPO: Mutex<Grupo> = Mutex::new(Grupo { encargos: Vec::new(), siguiente: 0, hilos: 0 });
/// Hay un encargo nuevo.
static HAY: Condvar = Condvar::new();
/// Alguien ha salido de un encargo.
static SALE: Condvar = Condvar::new();

fn grupo() -> MutexGuard<'static, Grupo> {
    GRUPO.lock().unwrap_or_else(|e| e.into_inner())
}

/// Arranca `n` hilos. Cada uno ayuda a arrancar a los demás.
fn arrancar(n: usize) {
    if n == 0 {
        return;
    }
    let mitad = (n - 1) / 2;
    let nuevo = std::thread::Builder::new().name("galgo".into()).spawn(move || {
        arrancar(mitad);
        atender()
    });
    match nuevo {
        Ok(_) => arrancar(n - 1 - mitad),
        // Sin más hilos se sigue con los que haya.
        Err(_) => grupo().hilos -= n,
    }
}
fn atender() {
    let mut g = grupo();
    loop {
        let Some(e) = g.encargos.iter_mut().find(|e| e.caben > 0) else {
            g = HAY.wait(g).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        e.caben -= 1;
        e.dentro += 1;
        let (id, f) = (e.id, e.f);
        drop(g);
        // Quien lo encargó no se va mientras `dentro` no sea cero.
        let r = catch_unwind(AssertUnwindSafe(|| unsafe { (*f)() }));
        g = grupo();
        let e = g.encargos.iter_mut().find(|e| e.id == id).expect("un encargo no se retira con alguien dentro");
        e.dentro -= 1;
        if let Err(p) = r {
            e.fallo.get_or_insert(p);
        }
        if e.dentro == 0 {
            SALE.notify_all();
        }
    }
}
/// Ejecuta `f` en este hilo y, a la vez, en otros `otros` como mucho. Vuelve cuando han acabado todos.
fn entre_varios(otros: usize, f: &(dyn Fn() + Sync)) {
    let id = {
        let mut g = grupo();
        let faltan = (nucleos() - 1).saturating_sub(g.hilos);
        g.hilos += faltan;
        g.siguiente += 1;
        let id = g.siguiente;
        // Solo se le quita la vida al tipo: se retira antes de volver.
        let f = unsafe { std::mem::transmute::<*const (dyn Fn() + Sync + '_), *const (dyn Fn() + Sync + 'static)>(f) };
        g.encargos.push(Encargo { id, f, caben: otros, dentro: 0, fallo: None });
        drop(g);
        arrancar(faltan);
        id
    };
    if otros + 1 >= nucleos() {
        HAY.notify_all();
    } else {
        (0..otros).for_each(|_| HAY.notify_one());
    }
    let r = catch_unwind(AssertUnwindSafe(f));
    let mut g = grupo();
    let e = loop {
        let i = g.encargos.iter().position(|e| e.id == id).expect("solo lo retira quien lo encargó");
        g.encargos[i].caben = 0;
        if g.encargos[i].dentro == 0 {
            break g.encargos.swap_remove(i);
        }
        g = SALE.wait(g).unwrap_or_else(|e| e.into_inner());
    };
    drop(g);
    if let Some(p) = r.err().or(e.fallo) {
        resume_unwind(p);
    }
}

/// Ejecuta `f(estado, i)` para cada `i < n`. Cada hilo tiene su propio estado, creado por `nuevo`.
pub fn paralelo<E>(n: usize, nuevo: impl Fn() -> E + Sync, f: impl Fn(&mut E, usize) + Sync) {
    let sig = AtomicUsize::new(0);
    let trabajar = || {
        let mut i = sig.fetch_add(1, Relaxed);
        if i >= n {
            return;
        }
        let mut e = nuevo();
        while i < n {
            f(&mut e, i);
            i = sig.fetch_add(1, Relaxed);
        }
    };
    let otros = nucleos().min(n).saturating_sub(1);
    if otros == 0 {
        trabajar();
    } else {
        entre_varios(otros, &trabajar);
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn repartos_dentro_de_repartos() {
        for _ in 0..200 {
            let s = AtomicU64::new(0);
            paralelo(20, || (), |_, i| {
                paralelo(30, || (), |_, j| {
                    s.fetch_add((i * 30 + j) as u64, Relaxed);
                });
            });
            assert_eq!(s.into_inner(), 599 * 600 / 2);
        }
    }
    #[test]
    fn varios_a_la_vez() {
        std::thread::scope(|h| {
            for _ in 0..8 {
                h.spawn(|| {
                    for n in 0..300 {
                        let v: Vec<AtomicU64> = (0..n).map(|_| AtomicU64::new(0)).collect();
                        paralelo(n, || (), |_, i| {
                            v[i].fetch_add(1, Relaxed);
                        });
                        assert!(v.iter().all(|v| v.load(Relaxed) == 1));
                    }
                });
            }
        });
    }
    #[test]
    fn un_fallo_llega_a_quien_lo_pide() {
        let r = catch_unwind(|| {
            paralelo(50, || (), |_, i| {
                if i == 33 {
                    panic!("a propósito");
                }
            })
        });
        assert!(r.is_err());
        paralelo(50, || (), |_, _| {});
    }
}
