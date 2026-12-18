//! Mide una función PostScript de dos entradas en una rejilla, en un solo hilo:  ps_banco FICHERO.ps X0 X1 Y0 Y1 [LADO]
use galgo::postscript::Programa;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t = std::fs::read(&a[1]).unwrap();
    let n: [f64; 4] = std::array::from_fn(|i| a[2 + i].parse().unwrap());
    let lado: usize = a.get(6).map_or(1000, |x| x.parse().unwrap());
    let p = Programa::compilar(&t, 2, 3).unwrap();
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    for j in 0..lado {
        for i in 0..lado {
            xs.push(n[0] + (n[1] - n[0]) * (i as f64 + 0.5) / lado as f64);
            ys.push(n[3] - (n[3] - n[2]) * (j as f64 + 0.5) / lado as f64);
        }
    }
    let mut mejor = f64::MAX;
    let mut suma = 0.0;
    for _ in 0..5 {
        let mut sal = vec![Vec::new(); 3];
        let t = Instant::now();
        p.evaluar(vec![xs.clone(), ys.clone()], &mut sal);
        mejor = mejor.min(t.elapsed().as_secs_f64());
        suma = sal.iter().flatten().sum::<f64>();
    }
    println!("{:.1} ms, suma {suma}", mejor * 1e3);
}
