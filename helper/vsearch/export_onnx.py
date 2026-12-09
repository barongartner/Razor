"""Export an OpenCLIP model to two ONNX files (image tower, text tower) plus model.json and the
BPE vocab, so the runtime (clipcore.py) needs only onnxruntime, numpy and Pillow, not torch.

Runs once on the helper inside the export venv (torch + open_clip + timm):

    venv/bin/python export_onnx.py MobileCLIP2-S0 dfndr2b ~/razor/vsearch/models/mobileclip2-s0

It checks that the ONNX outputs match torch and that clipcore's tokenizer gives the same ids as
open_clip's, and refuses to write model.json if either check fails.
"""

import json
import os
import shutil
import sys
import time

import numpy as np
import torch
import open_clip
from open_clip.model import get_model_preprocess_cfg

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import clipcore  # noqa: E402


class Vis(torch.nn.Module):
    def __init__(self, m):
        super().__init__()
        self.m = m

    def forward(self, x):
        f = self.m.encode_image(x)
        return f / f.norm(dim=-1, keepdim=True)


class Txt(torch.nn.Module):
    def __init__(self, m):
        super().__init__()
        self.m = m

    def forward(self, t):
        f = self.m.encode_text(t)
        return f / f.norm(dim=-1, keepdim=True)


def main():
    name, tag, out = sys.argv[1], sys.argv[2], os.path.expanduser(sys.argv[3])
    os.makedirs(out, exist_ok=True)
    torch.set_num_threads(4)
    model, _, _ = open_clip.create_model_and_transforms(name, pretrained=tag)
    model.eval()
    try:
        from timm.utils.model import reparameterize_model

        model = reparameterize_model(model)
    except Exception as e:  # ViTs have nothing to fold
        print("reparameterize skipped:", e)
    pp = get_model_preprocess_cfg(model)
    size = pp.get("size", 224)
    size = size[0] if isinstance(size, (list, tuple)) else int(size)
    tok = open_clip.get_tokenizer(name)

    vis_path, txt_path = os.path.join(out, "visual.onnx"), os.path.join(out, "text.onnx")
    x = torch.rand(2, 3, size, size)
    t = tok(["a goalie making a save", "sunset over the lake"])
    with torch.inference_mode():
        ref_v = Vis(model)(x).numpy()
        ref_t = Txt(model)(t).numpy()
    torch.onnx.export(
        Vis(model), (x,), vis_path, input_names=["pixels"], output_names=["embeds"],
        dynamic_axes={"pixels": {0: "b"}, "embeds": {0: "b"}}, opset_version=17, do_constant_folding=True,
    )
    torch.onnx.export(
        Txt(model), (t,), txt_path, input_names=["tokens"], output_names=["embeds"],
        dynamic_axes={"tokens": {0: "b"}, "embeds": {0: "b"}}, opset_version=17, do_constant_folding=True,
    )
    shutil.copy(open_clip.tokenizer.default_bpe(), os.path.join(out, "bpe_simple_vocab_16e6.txt.gz"))

    meta = {
        "id": f"{name}/{tag}",
        "name": name,
        "pretrained": tag,
        "dim": int(ref_v.shape[1]),
        "size": size,
        "mean": [float(v) for v in pp.get("mean", (0.48145466, 0.4578275, 0.40821073))],
        "std": [float(v) for v in pp.get("std", (0.26862954, 0.26130258, 0.27577711))],
        "interpolation": pp.get("interpolation", "bicubic"),
        "context_length": int(t.shape[1]),
        "logit_scale": float(model.logit_scale.exp().item()),
        "exported": time.strftime("%Y-%m-%d %H:%M"),
    }

    import onnxruntime as ort

    sv = ort.InferenceSession(vis_path, providers=["CPUExecutionProvider"])
    st = ort.InferenceSession(txt_path, providers=["CPUExecutionProvider"])
    ov = sv.run(None, {"pixels": x.numpy()})[0]
    ot = st.run(None, {"tokens": t.numpy()})[0]
    dv, dt = float(np.abs(ov - ref_v).max()), float(np.abs(ot - ref_t).max())
    print(f"onnx vs torch max diff: visual {dv:.2e} text {dt:.2e}")
    if dv > 1e-3 or dt > 1e-3:
        sys.exit("ONNX output does not match torch")

    mine = clipcore.Tokenizer(os.path.join(out, "bpe_simple_vocab_16e6.txt.gz"), meta["context_length"])
    probe = [
        "a goalie making a save", "Close-up of a phone!", "  crowd   cheering at the RINK  ",
        "sunset", "hockey's best goal, 2026", "caf\N{LATIN SMALL LETTER E WITH ACUTE} menu &amp; prices", "",
    ]
    want = tok(probe).numpy()
    got = mine(probe)
    if not np.array_equal(want, got):
        bad = [p for p, a, b in zip(probe, want, got) if not np.array_equal(a, b)]
        sys.exit(f"tokenizer mismatch on {bad}")
    print("tokenizer matches open_clip on", len(probe), "probes")

    with open(os.path.join(out, "model.json"), "w") as f:
        json.dump(meta, f, indent=1)
    print(json.dumps(meta))


if __name__ == "__main__":
    main()
