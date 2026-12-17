# Galgo

Lector de PDF con motor propio, en Rust y sin dependencias, para [PDF arena](https://github.com/devruso-php-caca/pdf-arena).

**Estado:** abre PDFs, encuentra cualquier página y dibuja paths, trazos, guiones, recortes, imágenes y texto en
Helvetica. Todavía no dibuja sombreados, patrones ni transparencias; si una página los usa, da un error en vez de una
imagen incompleta.

- `src/inflar.rs`: núcleo Deflate, con marcadores para la ventana desconocida, y buscador de bloques.
- `src/flujo.rs`: un solo flujo repartido entre todos los hilos, sin barreras ni lotes.
- `src/objeto.rs`: objetos PDF y analizador léxico.
- `src/documento.rs`: xref clásica y comprimida, actualizaciones incrementales, object streams y filtros.
- `src/arbol.rs`: árbol de páginas, con un índice paralelo para los árboles degenerados.
- `src/contenido.rs`: intérprete del contenido. Cada hilo interpreta su trozo suponiendo el estado gráfico con el que empieza, y
  al coserlos se comprueba.
- `src/pintor.rs`: rasterizador por área cubierta exacta, con tratamiento aparte para lo mucho más fino que un píxel.
- `src/pintura.rs`: lo que pinta sin ser un color uniforme. Las imágenes enormes se reducen mientras se descomprimen.
- `src/dibujo.rs`: de página a imagen. Lo pequeño se pinta por franjas; lo enorme, por capas que se componen en orden.
- `src/fuente.rs`: lector mínimo de TrueType.
- `src/main.rs`: el adaptador de la arena.

```sh
cargo test --release
cargo run --release --bin galgo -- FICHERO.pdf 1000 SALIDA 1
cargo run --release --example paginas -- FICHERO.pdf 1
cargo run --release --bin banco_gigapixel -- singularidad_gigapixel.pdf [HILOS] [ZONA_KB] [SALIDA.ppm]
```

En macOS, `banco/duelo.sh` compara el descompresor con el de Quijote, y `banco/arena.sh` los dos lectores completos. El segundo
descarga y compila MuPDF para Quijote; Galgo no lo usa.

`tests/dibujo.rs` compara el pintor con un cálculo a fuerza bruta, y lo que sale dibujando a trozos con lo que sale de una vez.

## Licencias

El código es MIT. `fuentes/LiberationSans-Regular.ttf` sustituye a Helvetica y tiene su propia licencia, la SIL Open Font License
([fuentes/LICENSE-Liberation.txt](fuentes/LICENSE-Liberation.txt)).

## Límites conocidos

- No abre ficheros cifrados ni repara xref rotas. El único filtro es Flate.
- No se comprueba el Adler-32 de los flujos zlib.
- Un trozo muy comprimido hace crecer su búfer sin límite.
- De las fuentes, solo Helvetica sin incrustar y con WinAnsiEncoding.
- Dentro de un mismo píxel, las áreas de un path que se solapan se suman: donde dos tramos casi paralelos comparten píxeles, el
  resultado puede quedar algo más oscuro de lo exacto.
- El índice de páginas solo mira dentro de los object streams. Un árbol degenerado con los nodos sueltos va por el camino lento.
