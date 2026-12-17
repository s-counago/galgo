# Galgo

Lector de PDF con motor propio, en Rust y sin dependencias, para [PDF arena](https://github.com/devruso-php-caca/pdf-arena).

**Estado:** abre PDFs, encuentra cualquier página y descomprime en paralelo. Todavía no dibuja.

- `src/inflar.rs`: núcleo Deflate, con marcadores para la ventana desconocida, y buscador de bloques.
- `src/flujo.rs`: un solo flujo repartido entre todos los hilos, sin barreras ni lotes.
- `src/objeto.rs`: objetos PDF y analizador léxico.
- `src/documento.rs`: xref clásica y comprimida, actualizaciones incrementales, object streams y filtros.
- `src/arbol.rs`: árbol de páginas, con un índice paralelo para los árboles degenerados.
- `src/main.rs`: el adaptador de la arena.

```sh
cargo test --release
cargo run --release --example paginas -- FICHERO.pdf 1
cargo run --release --bin banco_gigapixel -- singularidad_gigapixel.pdf [HILOS] [ZONA_KB] [SALIDA.ppm]
```

`banco/duelo.sh` compara el descompresor con el de Quijote en macOS.

## Límites conocidos

- No abre ficheros cifrados ni repara xref rotas. El único filtro es Flate.
- No se comprueba el Adler-32 de los flujos zlib.
- Un trozo muy comprimido hace crecer su búfer sin límite.
- El índice de páginas solo mira dentro de los object streams. Un árbol degenerado con los nodos sueltos va por el camino lento.
