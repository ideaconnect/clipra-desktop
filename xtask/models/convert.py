"""Converts a pinned MediaPipe .tflite model to ONNX, for `cargo xtask models` (ADR 0005).

    python -I convert.py <model.tflite> <model.onnx> <opset> <check-image> <work-folder>

tf2onnx converts the TFLite builtin ops. Two things in the MediaPipe models it cannot read, and
this script handles them first:

- `Convolution2DTransposeBias`, MediaPipe's own custom op (a transposed convolution with a bias,
  the selfie segmenter's last layer): it is handed to tf2onnx as TensorFlow's
  `Conv2DBackpropInput` and an `Add`, with the padding and strides from the op's options
  (TfLiteTransposeConvParams: padding, stride_w, stride_h, as three int32).
- Sparse weights with `DENSIFY` ops (BlazeFace full range sparse): LiteRT densifies them, and a
  copy of the model with those weights stored dense and without the `DENSIFY` ops is converted.

Reshapes that keep their input's shape are dropped (tf2onnx removes them in some runs only),
and the names tf2onnx makes are replaced by names from each tensor's place in the graph, so the
output is the same byte for byte on every run.

Last, the original .tflite runs on LiteRT and the .onnx on ONNX Runtime (CPU) with the same
inputs (the check image squeezed to the model's input, a flat grey and a seeded noise picture);
the largest difference of every output is printed on a `CLIPRA-CHECK` line as JSON, which
`xtask models` records in the provenance file and checks against its tolerance.
"""

import json
import os
import sys

import numpy as np
import onnx
import onnx.numpy_helper
import onnx.shape_inference
from PIL import Image

from tf2onnx import convert, utils
from tf2onnx.handler import tfl_op
from tf2onnx.tflite import Model as TflModel

# TfLitePadding: 1 is SAME, 2 is VALID.
PADDING = {1: "SAME", 2: "VALID"}

# The options of each Convolution2DTransposeBias op, by its output tensor's name.
TRANSPOSE_CONV_OPTIONS = {}


def read_custom_ops(path):
    """Reads the options of MediaPipe's custom ops from the .tflite file."""
    model = TflModel.Model.GetRootAsModel(open(path, "rb").read(), 0)
    codes = [model.OperatorCodes(i) for i in range(model.OperatorCodesLength())]
    for s in range(model.SubgraphsLength()):
        graph = model.Subgraphs(s)
        for i in range(graph.OperatorsLength()):
            op = graph.Operators(i)
            custom = codes[op.OpcodeIndex()].CustomCode()
            if custom is None:
                continue
            custom = custom.decode()
            if custom != "Convolution2DTransposeBias":
                raise SystemExit(f"{path}: custom op {custom} has no conversion")
            padding, stride_w, stride_h = np.frombuffer(
                op.CustomOptionsAsNumpy().tobytes(), dtype="<i4"
            )
            output = graph.Tensors(op.Outputs(0)).Name().decode()
            TRANSPOSE_CONV_OPTIONS[output] = (PADDING[int(padding)], int(stride_w), int(stride_h))


@tfl_op(["TFL_Convolution2DTransposeBias"], tf_op="Conv2DBackpropInput")
class Convolution2DTransposeBias:
    """MediaPipe's transposed convolution with a bias, as TFL_TRANSPOSE_CONV is converted."""

    @classmethod
    def to_tf(cls, ctx, node, **kwargs):
        padding, stride_w, stride_h = TRANSPOSE_CONV_OPTIONS[node.output[0]]
        data, kernel, bias = node.input
        shape = ctx.get_shape(node.output[0])
        utils.make_sure(shape and all(d > 0 for d in shape), "a static output shape")
        output_shape = ctx.make_const(utils.make_name("output_shape"), np.array(shape, np.int32))
        # TFLite keeps the kernel as [out, height, width, in]; TensorFlow wants
        # [height, width, out, in].
        ctx.replace_inputs(node, [output_shape.output[0], kernel, data])
        transpose = ctx.insert_new_node_on_input(node, "Transpose", kernel, perm=[1, 2, 0, 3])
        transpose.skip_conversion = True
        node.attr.clear()
        node.set_attr("strides", [1, stride_h, stride_w, 1])
        node.set_attr("padding", padding)
        node.set_attr("data_format", "NHWC")
        node.set_attr("dilations", [1, 1, 1, 1])
        add = ctx.insert_new_node_on_output("Add", node.output[0], name=utils.make_name("bias"))
        ctx.replace_inputs(add, [node.output[0], bias])
        ctx.copy_shape(node.output[0], add.output[0])
        ctx.copy_dtype(node.output[0], add.output[0])


def litert(path, **options):
    from ai_edge_litert.interpreter import Interpreter

    interpreter = Interpreter(model_path=path, num_threads=1, **options)
    interpreter.allocate_tensors()
    return interpreter


def densified(path, work):
    """A copy of the model at `path` with its sparse weights stored dense and its DENSIFY ops
    gone, written into `work`; `path` itself when it has none."""
    import flatbuffers
    from tensorflow.lite.python import schema_py_generated as schema

    model = schema.ModelT.InitFromObj(schema.Model.GetRootAsModel(open(path, "rb").read(), 0))
    densify = {
        i
        for i, code in enumerate(model.operatorCodes)
        if max(code.builtinCode, code.deprecatedBuiltinCode) == schema.BuiltinOperator.DENSIFY
    }
    if not densify:
        return path
    utils.make_sure(len(model.subgraphs) == 1, "one subgraph")
    graph = model.subgraphs[0]
    # The DENSIFY ops only read constants, so any input gives their outputs. Without XNNPACK,
    # which would take the sparse weights itself and leave the DENSIFY outputs unwritten.
    from ai_edge_litert.interpreter import OpResolverType

    interpreter = litert(
        path,
        experimental_preserve_all_tensors=True,
        experimental_op_resolver_type=OpResolverType.BUILTIN_WITHOUT_DEFAULT_DELEGATES,
    )
    (details,) = interpreter.get_input_details()
    interpreter.set_tensor(details["index"], np.zeros(details["shape"], details["dtype"]))
    interpreter.invoke()
    rewire = {}
    kept = []
    for op in graph.operators:
        if op.opcodeIndex not in densify:
            kept.append(op)
            continue
        (sparse,), (dense,) = op.inputs, op.outputs
        values = np.ascontiguousarray(interpreter.get_tensor(dense))
        tensor = graph.tensors[sparse]
        utils.make_sure(list(tensor.shape) == list(values.shape), "the dense shape")
        buffer = schema.BufferT()
        buffer.data = np.frombuffer(values.tobytes(), np.uint8)
        model.buffers.append(buffer)
        tensor.buffer = len(model.buffers) - 1
        tensor.sparsity = None
        rewire[dense] = sparse
    for op in kept:
        op.inputs = [rewire.get(int(i), int(i)) for i in op.inputs]
    graph.operators = kept
    builder = flatbuffers.Builder(1024)
    builder.Finish(model.Pack(builder), file_identifier=b"TFL3")
    out = os.path.join(work, os.path.basename(path).replace(".tflite", ".dense.tflite"))
    with open(out, "wb") as f:
        f.write(builder.Output())
    return out


def without_identity_reshapes(model):
    """Drops the Reshape nodes that keep their input's shape. tf2onnx removes them in some runs
    and not in others; without them the graph is the same every time."""
    graph = model.graph
    inferred = onnx.shape_inference.infer_shapes(model).graph
    shapes = {}
    for value in list(inferred.value_info) + list(inferred.input) + list(inferred.output):
        dims = value.type.tensor_type.shape.dim
        if all(d.HasField("dim_value") for d in dims):
            shapes[value.name] = [d.dim_value for d in dims]
    constants = {c.name: onnx.numpy_helper.to_array(c) for c in graph.initializer}
    outputs = {v.name for v in graph.output}
    rename = {}
    kept = []
    for node in graph.node:
        node.input[:] = [rename.get(name, name) for name in node.input]
        if node.op_type == "Reshape" and node.output[0] not in outputs:
            data, target = node.input[0], node.input[1]
            shape = shapes.get(data)
            if target in constants and shape is not None and constants[target].tolist() == shape:
                rename[node.output[0]] = data
                continue
        kept.append(node)
    del graph.node[:]
    graph.node.extend(kept)
    return model


def canonical(model):
    """Names every tensor and node by its place in the graph, and orders the constants by first
    use. tf2onnx numbers the names it makes in an order that changes from run to run; the graph
    itself does not, so after this the file is the same byte for byte."""
    graph = model.graph
    keep = {v.name for v in graph.input} | {v.name for v in graph.output}
    constants = {c.name: c for c in graph.initializer}
    rename = {}
    order = []
    for k, node in enumerate(graph.node):
        utils.make_sure(
            all(
                a.type not in (onnx.AttributeProto.GRAPH, onnx.AttributeProto.GRAPHS)
                for a in node.attribute
            ),
            "no subgraphs",
        )
        for name in node.input:
            if name in constants and name not in rename:
                rename[name] = f"c{len(order)}"
                order.append(name)
        node.input[:] = [rename.get(name, name) for name in node.input]
        for j, name in enumerate(node.output):
            if name not in keep:
                rename[name] = f"t{k}" if len(node.output) == 1 else f"t{k}_{j}"
        node.output[:] = [rename.get(name, name) for name in node.output]
        node.name = f"{node.op_type}_{k}"
    used = [constants[name] for name in order]
    for constant in used:
        constant.name = rename[constant.name]
    del graph.initializer[:]
    graph.initializer.extend(used)
    del graph.value_info[:]
    return model


def check_inputs(shape, image):
    """The check pictures for an input of `shape` (NHWC), 0 to 1."""
    _, height, width, _ = shape
    squeezed = Image.open(image).convert("RGB").resize((width, height), Image.BILINEAR)
    pictures = [
        np.asarray(squeezed, dtype=np.float32) / 255.0,
        np.full((height, width, 3), 0.5, np.float32),
        np.random.default_rng(7).random((height, width, 3), dtype=np.float32),
    ]
    return [p[np.newaxis] for p in pictures]


def compare(tflite_path, onnx_path, image, signed):
    """The largest difference between LiteRT and ONNX Runtime per output. `signed` models
    (BlazeFace) take -1 to 1, the others 0 to 1, as mobile feeds them."""
    import onnxruntime

    interpreter = litert(tflite_path)
    (tfl_input,) = interpreter.get_input_details()
    tfl_outputs = interpreter.get_output_details()
    options = onnxruntime.SessionOptions()
    options.intra_op_num_threads = 1
    session = onnxruntime.InferenceSession(
        onnx_path, options, providers=["CPUExecutionProvider"]
    )
    onnx_input = session.get_inputs()[0].name
    onnx_outputs = [o.name for o in session.get_outputs()]
    worst = {}
    for picture in check_inputs(tfl_input["shape"], image):
        if signed:
            picture = picture * 2.0 - 1.0
        interpreter.set_tensor(tfl_input["index"], picture)
        interpreter.invoke()
        got = dict(zip(onnx_outputs, session.run(None, {onnx_input: picture})))
        for o in tfl_outputs:
            expected = interpreter.get_tensor(o["index"]).astype(np.float64)
            diff = float(np.max(np.abs(got[o["name"]].astype(np.float64) - expected)))
            worst[o["name"]] = max(worst.get(o["name"], 0.0), diff)
    return {
        "input": {"name": onnx_input, "shape": [int(d) for d in tfl_input["shape"]]},
        "outputs": [
            {"name": o["name"], "shape": [int(d) for d in o["shape"]]} for o in tfl_outputs
        ],
        "max_abs_diff": worst,
    }


def main():
    tflite_path, onnx_path, opset, image, work = sys.argv[1:6]
    read_custom_ops(tflite_path)
    source = densified(tflite_path, work)
    model, _ = convert.from_tflite(source, opset=int(opset))
    onnx.checker.check_model(model)
    onnx.save(canonical(without_identity_reshapes(model)), onnx_path)
    signed = "face" in os.path.basename(tflite_path)
    print("CLIPRA-CHECK " + json.dumps(compare(tflite_path, onnx_path, image, signed)))


if __name__ == "__main__":
    main()
