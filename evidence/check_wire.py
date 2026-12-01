#!/usr/bin/env python3
"""Independent verifier: decode emitted BMP; calculate expected wire bytes entirely."""
import pathlib
import struct
import sys

root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "evidence")
w, h = 960, 360
def read_preview(name):
    data = (root / name).read_bytes()
    assert data[:2] == b"BM"
    assert struct.unpack_from("<iiHH", data, 18) == (w, h, 1, 24)
    offset = struct.unpack_from("<I", data, 10)[0]
    assert len(data) == offset + w * h * 3
    return data[offset:]

def verify(rot, data):
    actual = (root / f"wire-{rot}.bin").read_bytes()
    assert len(actual) == 691216
    assert actual[:8].hex() == "ff000000001683c0"
    assert actual[-8:].hex() == "ffc0000000000000"
    def pixel(x,y):
        a,b = ((y,h-1-x) if rot == 90 else (w-1-y,x))
        i = ((h-1-b)*w+a)*3
        return data[i+2],data[i+1],data[i]
    expected = bytearray()
    for y in range(w):
        for x in range(0,h,2):
            a,b = pixel(x,y),pixel(x+1,y)
            r,g,bl = [x+y for x,y in zip(a,b)]
            yy = [16+(66*r+129*g+25*b+128)//256 for r,g,b in (a,b)]
            expected.extend([128+(-38*r-74*g+112*bl+256)//512,yy[0],128+(112*r-94*g-18*bl+256)//512,yy[1]])
    assert actual[8:-8] == expected
    print(f"{rot} degrees: 345600 pixels, all 691200 payload bytes and exact framing verified")

x = read_preview("preview-90.bmp")
assert x == read_preview("preview-270.bmp") == read_preview("studio.bmp")
print("Both daemon previews and studio preview are byte-identical")
for angle in (90,270):
    verify(angle,x)
assert (root/"wire-90.bin").read_bytes() != (root/"wire-270.bin").read_bytes()
