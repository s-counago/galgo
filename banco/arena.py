"""Mide por turnos los adaptadores y compara lo que pintan con lo de Galgo. Lo llama banco/arena.sh."""
import json
import os
import statistics
import struct
import subprocess
import sys
import zlib

import numpy as np

t, monstruos = sys.argv[1], sys.argv[2:]
LECTORES = {'galgo': 'target/release/galgo', 'kret': f'{t}/kret/kret-pdf-engine'}
VECES = 7
LENTO = 10


def ppm(ruta):
    b = open(ruta, 'rb').read()
    _, w, h, _ = b[:40].split(maxsplit=4)[:4]
    w, h = int(w), int(h)
    return np.frombuffer(b[-w * h * 3:], np.uint8).reshape(h, w, 3).astype(float)


def png(a, ruta):
    def trozo(t, d):
        return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
    h, w, _ = a.shape
    filas = b''.join(b'\0' + f.tobytes() for f in a.astype(np.uint8))
    with open(ruta, 'wb') as s:
        s.write(b'\x89PNG\r\n\x1a\n' + trozo(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0)) + trozo(b'IDAT', zlib.compress(filas)) + trozo(b'IEND', b''))


def medir(lector, pdf, prefijo, pagina):
    sal = subprocess.run(['/usr/bin/time', '-l', LECTORES[lector], pdf, '1000', prefijo, pagina], capture_output=True, text=True)
    pasos = [json.loads(x) for x in sal.stdout.splitlines() if x.startswith('{')]
    pag = next((p for p in pasos if p.get('paso') == 'pagina'), {'error': sal.stderr[-300:]})
    if 'error' in pag:
        return None, pag['error']
    mem = next(int(x.split()[0]) for x in sal.stderr.splitlines() if 'maximum resident' in x)
    abrir = next(p['s'] for p in pasos if p.get('paso') == 'abrir')
    return (abrir, pag['s'], mem / 1e6), None


for m in monstruos:
    m, _, n = m.partition(':')
    n = n or '1'
    pdf = f'{t}/out/singularidad_{m}.pdf'
    print(f'{m} p. {n}: {os.path.getsize(pdf) / 1e6:.1f} MB')
    datos = {x: [] for x in LECTORES}
    for _ in range(VECES):
        open(pdf, 'rb').read()  # en caché, para los dos igual
        for x in LECTORES:
            # Lo que tarda más de LENTO, una vez basta.
            if datos[x] and datos[x][0][1] > LENTO:
                continue
            r, error = medir(x, pdf, f'{t}/{x}_{m}', n)
            if error:
                print(f'  {x}: {error}')
                break
            datos[x].append(r)
    for x, d in datos.items():
        if d:
            p = sorted(v[1] for v in d)
            print(f'  {x:8} abrir {statistics.median(v[0] for v in d) * 1e3:7.2f} ms  página {statistics.median(p) * 1e3:8.1f} ms '
                  f'({p[0] * 1e3:.1f} a {p[-1] * 1e3:.1f})  memoria {max(v[2] for v in d):.0f} MB')
    if datos['galgo']:
        a = ppm(f'{t}/galgo_{m}_p{n}.ppm')
        os.makedirs(f'{t}/png', exist_ok=True)
        png(a, f'{t}/png/{m}_{n}_galgo.png')
        for x in LECTORES:
            if x != 'galgo' and datos[x]:
                b = ppm(f'{t}/{x}_{m}_p{n}.ppm')
                png(b, f'{t}/png/{m}_{n}_{x}.png')
                if a.shape == b.shape:
                    print(f'  {x}: color medio {a.mean((0, 1)).round(2)} y {b.mean((0, 1)).round(2)}, diferencia media {abs(a - b).mean():.3f}')
                else:
                    print(f'  {x}: tamaño {b.shape[1]} × {b.shape[0]} y el de Galgo {a.shape[1]} × {a.shape[0]}')
        sys.stdout.flush()
