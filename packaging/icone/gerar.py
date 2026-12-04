"""Gera o ícone do MyDriver (PNG e .ico) sem dependências: impressora branca
num quadrado azul arredondado, com uma marca verde de "pronto".
Uso: python3 packaging/icone/gerar.py"""
import struct, zlib, os

AZUL1, AZUL2 = (37, 99, 235), (29, 64, 175)
BRANCO, ESCURO, VERDE = (255, 255, 255), (30, 58, 138), (34, 197, 94)

def dentro_ret(x, y, x0, y0, x1, y1, r):
    if x < x0 or x > x1 or y < y0 or y > y1:
        return False
    cx = min(max(x, x0 + r), x1 - r)
    cy = min(max(y, y0 + r), y1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r

def cor(x, y):
    """Cor no espaço 0..256 (None = transparente)."""
    if not dentro_ret(x, y, 8, 8, 248, 248, 56):
        return None
    t = y / 256
    c = tuple(int(AZUL1[i] * (1 - t) + AZUL2[i] * t) for i in range(3))
    camadas = [
        ((76, 40, 180, 104, 10), (226, 232, 240)),   # papel entrando
        ((36, 92, 220, 184, 22), BRANCO),             # corpo
        ((64, 158, 192, 168, 4), ESCURO),             # fenda
        ((84, 162, 172, 222, 8), BRANCO),             # papel saindo
        ((100, 180, 156, 186, 3), (147, 197, 253)),   # linhas do papel
        ((100, 196, 140, 202, 3), (147, 197, 253)),
    ]
    for (x0, y0, x1, y1, r), k in camadas:
        if dentro_ret(x, y, x0, y0, x1, y1, r):
            c = k
    if (x - 188) ** 2 + (y - 120) ** 2 <= 11 ** 2:
        c = VERDE
    return c

def render(n):
    ss = 4 if n <= 64 else 2
    linhas = []
    for py in range(n):
        linha = bytearray([0])
        for px in range(n):
            acc = [0, 0, 0]; a = 0
            for sy in range(ss):
                for sx in range(ss):
                    x = (px + (sx + 0.5) / ss) * 256 / n
                    y = (py + (sy + 0.5) / ss) * 256 / n
                    c = cor(x, y)
                    if c:
                        a += 1
                        for i in range(3): acc[i] += c[i]
            if a:
                linha += bytes([acc[0] // a, acc[1] // a, acc[2] // a, 255 * a // (ss * ss)])
            else:
                linha += bytes(4)
        linhas.append(bytes(linha))
    return png(n, b"".join(linhas))

def png(n, cru):
    def bloco(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    return (b"\x89PNG\r\n\x1a\n" + bloco(b"IHDR", struct.pack(">IIBBBBB", n, n, 8, 6, 0, 0, 0))
            + bloco(b"IDAT", zlib.compress(cru, 9)) + bloco(b"IEND", b""))

def ico(pngs):
    cab = struct.pack("<HHH", 0, 1, len(pngs))
    dir_, dados, off = b"", b"", 6 + 16 * len(pngs)
    for n, p in pngs:
        dir_ += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(p), off)
        dados += p; off += len(p)
    return cab + dir_ + dados

aqui = os.path.dirname(os.path.abspath(__file__))
tam = [256, 64, 48, 32, 16]
pngs = [(n, render(n)) for n in tam]
open(os.path.join(aqui, "mydriver.ico"), "wb").write(ico(pngs))
open(os.path.join(aqui, "mydriver-256.png"), "wb").write(pngs[0][1])
open(os.path.join(aqui, "mydriver-64.png"), "wb").write(pngs[1][1])
print("ok")
