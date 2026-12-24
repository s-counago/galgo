# Galgo

Lector de PDF con motor propio, en Rust y sin dependencias, para [PDF arena](https://github.com/devruso-php-caca/pdf-arena).

**Estado:** dibuja los diez PDFs de la arena: paths, trazos, guiones, recortes, imágenes, sombreados, mallas, patrones,
transparencia y texto en Helvetica. Si una página usa algo que no conoce, da un error en vez de una imagen incompleta.

- `src/inflar.rs`: núcleo Deflate, con marcadores para la ventana desconocida, y buscador de bloques. Dos literales
  seguidos, o una copia corta con su distancia, salen de una sola consulta a la tabla. La idea es de la biblioteca estándar de
  [Blood](https://blood-lang.org) (MIT).
- `src/flujo.rs`: un solo flujo repartido entre todos los hilos, sin barreras ni lotes. Cada hilo decodifica dos
  zonas a la vez, entrelazadas, para no esperar a la tabla entre un símbolo y el siguiente.
  La salida va a búferes que no crecen: lo que no cabe en uno sigue en otro. En Windows, cada hilo lee con su propio descriptor.
- `src/objeto.rs`: objetos PDF y analizador léxico.
- `src/documento.rs`: xref clásica y comprimida, actualizaciones incrementales, object streams y filtros.
- `src/arbol.rs`: árbol de páginas, con un índice paralelo para los árboles degenerados.
- `src/contenido.rs`: intérprete del contenido. Cada hilo interpreta su trozo suponiendo el estado gráfico con el que empieza, y
  al coserlos se comprueba. Dónde acaba cada número se adivina sin esperar a sus cifras, así que se leen varios a la vez.
  - `contenido/formas.rs`: formularios, grupos, máscaras suaves y patrones. Lo que se repite se dibuja una vez y se reutiliza, así
    que anidarlo cuesta por niveles, no por copias.
  - `contenido/enorme.rs` y `contenido/costuras.rs`: trazos ampliados sin límite, y figuras que encajan sin dejar rendijas.
- `src/pintor.rs`: rasterizador por área cubierta exacta, con tratamiento aparte para lo mucho más fino que un píxel.
- `src/recorte.rs`: recortes, guardados por filas y solo con sus bordes.
- `src/pintura.rs`: lo que pinta sin ser un color uniforme. Las imágenes enormes se reducen mientras se descomprimen.
- `src/textura.rs`: formularios y celdas guardados ya dibujados, a varios tamaños.
- `src/sombra.rs` y `src/malla.rs`: sombreados. Los triángulos se pintan según se descomprimen, en cualquier orden.
- `src/funcion.rs` y `src/postscript.rs`: funciones. Los programas se convierten en un grafo sin pila, se les reconocen los bucles
  desenrollados y se ejecutan por columnas. Cada hilo va cogiendo filas sin vaciar sus carriles entre una y otra. Un
  punto sale del bucle cuando su estado se repite exactamente, bit a bit (sin tolerancias). Lo
  que solo se suma enteros sin que nadie lo lea, aunque sea a veces, es un contador y no cuenta como estado.
- `src/dibujo.rs`: de página a imagen. Lo pequeño se interpreta entero y se pinta; lo enorme, a trozos según se descomprime.
- `src/franjas.rs`: pinta lo enorme mientras llega. Cada hilo coge una franja de la página y pinta en orden lo que haya.
- `src/hilos.rs`: los hilos, que se arrancan una vez y se reparten las tareas.
- `src/fuente.rs`: lector mínimo de TrueType.
- `src/main.rs`: el adaptador de la arena.

```sh
cargo test --release
cargo run --release --bin galgo -- FICHERO.pdf 1000 SALIDA 1
cargo run --release --example paginas -- FICHERO.pdf 1
cargo run --release --bin banco_gigapixel -- singularidad_gigapixel.pdf [HILOS] [ZONA_KB] [SALIDA.ppm]
cargo run --release --example duelo -- FICHERO.pdf HILOS VECES
cargo run --release --example ps_banco -- FUNCION.ps X0 X1 Y0 Y1 [LADO]
```

En macOS, `banco/arena.sh` compara Galgo con kret-pdf-engine, el mejor rival de la arena, en todas sus pruebas. Lo descarga y
lo compila solo para medirlo; Galgo no lo usa.

`tests/dibujo.rs` compara el pintor con un cálculo a fuerza bruta, y lo que sale dibujando a trozos con lo que sale de una vez.
`tests/formas.rs` hace lo mismo con los sombreados y los patrones, y compara la transparencia con las fórmulas de la especificación.

## Licencias

El código es MIT. `fuentes/LiberationSans-Regular.ttf` sustituye a Helvetica y tiene su propia licencia, la SIL Open Font License
([fuentes/LICENSE-Liberation.txt](fuentes/LICENSE-Liberation.txt)).

## Límites conocidos

- No abre ficheros cifrados ni repara xref rotas. El único filtro es Flate.
- No se comprueba el Adler-32 de los flujos zlib.
- Un trozo muy comprimido ocupa todos los búferes que necesite, sin límite.
- De las fuentes, solo Helvetica sin incrustar y con WinAnsiEncoding.
- No dibuja mallas de parches (tipos 6 y 7), grupos de eliminación con más de un elemento, mezclas dentro de grupos sin aislar,
  plantillas pintadas con un patrón, `/Matte`, imágenes en línea ni texto como recorte.
- Los patrones de celda pequeña y los grupos pequeños con mucho contenido se leen de una textura: sus bordes salen algo más suaves.
- Una malla con muchos más triángulos que píxeles se lee en un punto por píxel: los pliegues salen sin suavizar.
- Dentro de un mismo píxel, las áreas de un path que se solapan se suman: donde dos tramos casi paralelos comparten píxeles, el
  resultado puede quedar algo más oscuro de lo exacto.
- El índice de páginas solo mira dentro de los object streams. Un árbol degenerado con los nodos sueltos va por el camino lento.
