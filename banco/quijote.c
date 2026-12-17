// Mide el descompresor de Quijote (PDF arena, MIT) con su propia reducción de imagen, para compararlo con
// banco_gigapixel. Se compila junto a su código sin modificar: ver banco/duelo.sh.
#include "base.h"
#include "inflar.h"
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>
typedef struct Doc Doc;
#if defined(__aarch64__)
#include <arm_neon.h>
#endif
#include "reduccion.inc"

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    static char b[65536];
    int fd = open(argv[1], O_RDONLY);
    if (fd < 0 || pread(fd, b, 65535, 0) < 0) return 1;
    char *w = memmem(b, 65535, "/Width", 6);
    int lado = atoi(w + 6), W = 1000;
    char *s = (char *)memmem(w, (size_t)(b + 65535 - w), "stream\n", 7) + 7;
    struct stat st;
    fstat(fd, &st);
    double t0 = reloj();
    Reduccion r = {0};
    r.W = r.H = lado;
    r.nc = 3;
    r.w = r.h = W;
    r.fila_bytes = (uint64_t)lado * 3;
    r.total = r.fila_bytes * (uint64_t)lado;
    r.xb = xmalloc(sizeof(int32_t) * (size_t)(W + 1));
    r.yb = xmalloc(sizeof(int32_t) * (size_t)(W + 1));
    for (int i = 0; i <= W; i++) r.xb[i] = r.yb[i] = (int32_t)(((int64_t)i * lado + W / 2) / W);
    r.xde = xmalloc(sizeof(uint16_t) * (size_t)lado);
    for (int X = 0; X < W; X++)
        for (int x = r.xb[X]; x < r.xb[X + 1]; x++) r.xde[x] = (uint16_t)X;
    r.acum = xcalloc((size_t)W, sizeof *r.acum);
    r.px = xmalloc(3000000);
    FlujoCfg cfg = {.fd = fd, .pos = s - b, .len = st.st_size - (s - b), .flate = 1, .trozo = 112 * 1024};
    int res = flujo_por_lotes(&cfg, lote_imagen, &r);
    double t = reloj() - t0;
    printf("quijote: %.3f s, %.2f GB/s (res %d, filas %d); leer %.2f, decodificar %.2f, coser %.2f, resolver y adler %.2f\n",
           t, (double)r.total / t / 1e9, res, r.hechas, flujo_estad.t_leer, flujo_estad.t_decodificar,
           flujo_estad.t_coser, flujo_estad.t_resolver);
    if (argc > 2) {
        FILE *f = fopen(argv[2], "wb");
        fprintf(f, "P6\n1000 1000\n255\n");
        fwrite(r.px, 1, 3000000, f);
        fclose(f);
    }
    return 0;
}
