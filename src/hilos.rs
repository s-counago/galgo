//! Reparto de tareas independientes.
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub fn nucleos() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Ejecuta `f(estado, i)` para cada `i < n`. Cada hilo tiene su propio estado, creado por `nuevo`.
pub fn paralelo<E>(n: usize, nuevo: impl Fn() -> E + Sync, f: impl Fn(&mut E, usize) + Sync) {
    let sig = AtomicUsize::new(0);
    let trabajar = || {
        let mut e = nuevo();
        loop {
            let i = sig.fetch_add(1, Relaxed);
            if i >= n {
                break;
            }
            f(&mut e, i);
        }
    };
    std::thread::scope(|s| {
        for _ in 1..nucleos().min(n) {
            s.spawn(trabajar);
        }
        trabajar();
    });
}
