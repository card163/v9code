import struct, zlib, sys
d = open(sys.argv[1], 'rb').read()
sig, flavor, length, n = struct.unpack('>4sIIH', d[:14])
assert sig == b'wOFF'
tabs = [struct.unpack('>4sIIII', d[44+20*i:64+20*i]) for i in range(n)]
tabs.sort(key=lambda t: t[0])
hdr = 12 + 16*n
import math
es = 2**int(math.log2(n)); 
out = bytearray(struct.pack('>IHHHH', flavor, n, es*16, int(math.log2(es)), n*16-es*16))
off = hdr; body = bytearray(); ents = bytearray()
for tag, o, cl, ol, ck in tabs:
    raw = d[o:o+cl]
    if cl != ol: raw = zlib.decompress(raw)
    ents += struct.pack('>4sIII', tag, ck, hdr+len(body), ol)
    body += raw + b'\0'*((4-len(raw)%4)%4)
open(sys.argv[2], 'wb').write(out+ents+body)
