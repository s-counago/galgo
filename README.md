# Galgo

Lector de PDF con motor propio, en Rust, para [PDF arena](https://github.com/devruso-php-caca/pdf-arena).

**Estado:** solo existe el descompresor Deflate paralelo. Todavía no abre ni dibuja PDFs.

- `src/inflar.rs`: núcleo Deflate, con marcadores para la ventana desconocida, y buscador de bloques.
- `src/flujo.rs`: un solo flujo repartido entre todos los hilos, sin barreras ni lotes.
- `src/bin/banco_gigapixel.rs`: reduce la imagen del gigapíxel a 1000 px y mide el tiempo.
- `src/bin/banco_nucleo.rs`: un solo hilo, de uno en uno y con dos flujos entrelazados.

```sh
cargo test --release
cargo run --release --bin banco_gigapixel -- singularidad_gigapixel.pdf [HILOS] [ZONA_KB] [SALIDA.ppm]
```

No se comprueba el Adler-32 de los flujos zlib.

Pendiente: un trozo muy comprimido hace crecer su búfer sin límite, y falta medir en ARM.
