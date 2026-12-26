"""Packs DeepFilterNet3_onnx.tar.gz from https://github.com/Rikorose/DeepFilterNet/tree/main/models
into dfn3.bin: every weight as a little-endian half float, in the order src/deep.rs reads them.
Matrices are stored one input after another, which is the order the code multiplies them in.

    python3 export.py folder-with-the-onnx-files dfn3.bin
"""
import sys
import numpy as np
import onnx
from onnx import numpy_helper

out = []


def put(a):
    out.append(np.ascontiguousarray(a, dtype=np.float32).ravel())


for name in ("enc", "erb_dec", "df_dec"):
    g = onnx.load(f"{sys.argv[1]}/{name}.onnx").graph
    val = {i.name: numpy_helper.to_array(i) for i in g.initializer}
    val.update({n.output[0]: numpy_helper.to_array(n.attribute[0].t) for n in g.node if n.op_type == "Constant"})
    for n in g.node:
        w = [val.get(i) for i in n.input]
        if n.op_type in ("Conv", "ConvTranspose"):
            group = next(a.i for a in n.attribute if a.name == "group")
            c, i, t, f = w[1].shape
            if (t, f) == (5, 1):
                put(w[1][..., 0].transpose(0, 2, 1))
            elif group == 2:
                put(w[1][:32].reshape(32, 9).T)
                put(w[1][32:].reshape(32, 9).T)
            elif t == 3:
                put(w[1].reshape(c, 9).T)
            elif (c, i) == (1, 64):
                put(w[1][0, :, 0].T)
            elif group == c:
                put(w[1][:, 0, 0].T)
            else:
                put(w[1][..., 0, 0].T)
            if len(w) > 2:
                put(w[2])
        elif n.op_type == "Einsum":
            put(w[1])
        elif n.op_type == "GRU":
            put(w[1][0].T)
            put(w[2][0].T)
            b, r = w[3][0][:768].copy(), w[3][0][768:]
            b[:512] += r[:512]
            put(b)
            put(r[512:])
        elif name == "enc" and n.op_type == "MatMul":
            put(w[1])
        elif name == "enc" and n.op_type == "Add" and w[0] is not None and w[0].shape == (1,):
            put(w[0])

data = np.concatenate(out)
assert np.abs(data).max() < 65000
data.astype("<f2").tofile(sys.argv[2])
print(len(data), "weights")
