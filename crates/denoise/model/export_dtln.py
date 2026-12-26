"""Packs pretrained_model/model_1.onnx and model_2.onnx from https://github.com/breizhn/DTLN into dtln.bin:
every weight as a little-endian half float, in the order src/dual.rs reads them.

    python3 export_dtln.py folder-with-the-onnx-files dtln.bin

laughs.rnn is leavened-quisling from https://github.com/GregorR/rnnoise-models, put through the
convert_rnnoise.py that comes with nnnoiseless.
"""
import sys
import numpy as np
import onnx
from onnx import numpy_helper

out = []


def put(a):
    out.append(np.ascontiguousarray(a, dtype=np.float32).ravel())


def load(i):
    g = onnx.load(f"{sys.argv[1]}/model_{i}.onnx").graph
    return {t.name.replace("model_2/", "").replace("/ReadVariableOp/resource:0", ""): numpy_helper.to_array(t) for t in g.initializer}


# Gates in the order input, forget, new, output. ONNX has output second.
ORDER = np.concatenate([np.arange(k * 128, k * 128 + 128) for k in (0, 2, 3, 1)])
a = load(1)
for n in ("lstm_4", "lstm_5"):
    put(a[n + "_W"][0][ORDER].T)
    put(a[n + "_R"][0][ORDER].T)
    b = a[n + "_B"][0]
    put(b[:512][ORDER] + b[512:][ORDER])
put(a["dense_2/kernel:0"])
put(a["dense_2/bias:0"])
b = load(2)
put(b["conv1d_2/kernel:0"][..., 0].T)
put(b["instant_layer_normalization_1/mul"])
put(b["instant_layer_normalization_1/add_1"])
for n in ("lstm_6", "lstm_7"):
    put(b[n + "/MatMul"])
    put(b[n + "/MatMul_1"])
    put(b[n + "/BiasAdd"])
put(b["dense_3/Tensordot/Reshape_1:0"])
put(b["dense_3/BiasAdd"])
put(b["conv1d_3/kernel:0"][..., 0].T)

data = np.concatenate(out)
assert np.abs(data).max() < 65000
data.astype("<f2").tofile(sys.argv[2])
print(len(data), "weights")
