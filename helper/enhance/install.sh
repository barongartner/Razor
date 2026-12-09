#!/bin/bash
# Sets up Razor's AI audio tools on the render helper. razor-enhance uploads and runs this
# itself when the helper is missing anything; it is safe to run again (it only fetches what's
# missing or fails its checksum).
#
# Layout under $RAZOR_ENHANCE_HOME (default ~/razor/enhance):
#   bin/deep-filter          DeepFilterNet 0.5.6 CLI (Rust, DeepFilterNet 3 model built in)
#   models/demucs/955717e8-8726e21a.th   HTDemucs (Meta, MIT)
#   models/mrx_default.pth   MRX dialogue/music/effects model (MERL cocktail-fork, MIT)
#   models/Cnn14_mAP0431.pth PANNs CNN14 AudioSet tagger (Kong et al., MIT)
#   models/class_labels_indices.csv, models/ontology.json   AudioSet labels and hierarchy
#   mrx-src/                 MRX model code (pinned commit)
#   pylib/                   Python packages the ~/cb venv lacks, installed beside it
#   jobs/                    per-job scratch, removed after each job
set -euo pipefail
ROOT="${RAZOR_ENHANCE_HOME:-$HOME/razor/enhance}"
PY="${RAZOR_PYTHON:-$HOME/cb/bin/python}"
mkdir -p "$ROOT/bin" "$ROOT/models/demucs" "$ROOT/pylib" "$ROOT/jobs"

fetch() { # url dest sha256
  if [ -f "$2" ] && echo "$3  $2" | sha256sum -c --status; then return 0; fi
  echo "fetching $(basename "$2")"
  curl -fsSL --retry 3 -o "$2.part" "$1"
  if ! echo "$3  $2.part" | sha256sum -c --status; then
    echo "checksum mismatch: $2" >&2
    rm -f "$2.part"
    exit 1
  fi
  mv -f "$2.part" "$2"
}

fetch https://github.com/Rikorose/DeepFilterNet/releases/download/v0.5.6/deep-filter-0.5.6-x86_64-unknown-linux-musl \
  "$ROOT/bin/deep-filter" 70775e251eee44c0f2451a1e833326cf8bcbbe304d3e7cd12851e6fce72ef7da
chmod +x "$ROOT/bin/deep-filter"
fetch https://dl.fbaipublicfiles.com/demucs/hybrid_transformer/955717e8-8726e21a.th \
  "$ROOT/models/demucs/955717e8-8726e21a.th" 8726e21a993978c7ba086d3872e7608d7d5bfca646ca4aca459ffda844faa8b4
fetch https://media.githubusercontent.com/media/merlresearch/cocktail-fork-separation/main/checkpoints/default_mrx_pre_trained_weights.pth \
  "$ROOT/models/mrx_default.pth" 9cecc071c9e58afda34d1a98609a1540f61320e718bafecc4c9c1c5e3ed20a0c
fetch "https://zenodo.org/records/3987831/files/Cnn14_mAP%3D0.431.pth?download=1" \
  "$ROOT/models/Cnn14_mAP0431.pth" 0dc499e40e9761ef5ea061ffc77697697f277f6a960894903df3ada000e34b31
fetch http://storage.googleapis.com/us_audioset/youtube_corpus/v1/csv/class_labels_indices.csv \
  "$ROOT/models/class_labels_indices.csv" cdd1049833c4b86127c2773ac0d14a2754b6a6d0d1798002ed5c66e699708429
fetch https://raw.githubusercontent.com/audioset/ontology/master/ontology.json \
  "$ROOT/models/ontology.json" 9c685f4403eecc3ca9be37fd7285cf212feaaea6ff7229d3e7ca89e0d1f2d15d

MRX_COMMIT=19b3de827ebc4bfb014570cf92dd32b4ee3b6921
if [ "$(git -C "$ROOT/mrx-src" rev-parse HEAD 2>/dev/null || true)" != "$MRX_COMMIT" ]; then
  rm -rf "$ROOT/mrx-src"
  git clone -q https://github.com/merlresearch/cocktail-fork-separation.git "$ROOT/mrx-src"
  git -C "$ROOT/mrx-src" checkout -q "$MRX_COMMIT"
fi

if ! PYTHONPATH="$ROOT/pylib" "$PY" -c "import demucs.apply, julius, torchlibrosa, pyloudnorm, soundfile, scipy" 2>/dev/null; then
  "$PY" -m pip install -q --upgrade --target "$ROOT/pylib" --no-deps \
    demucs==4.0.1 dora-search==0.1.13 einops==0.8.2 julius==0.2.8 openunmix==1.3.0 tqdm==4.70.1 \
    pyyaml==6.0.4 torchlibrosa==0.1.0 pyloudnorm==0.2.0 treetable==0.2.6 retrying==1.4.2 \
    submitit==1.5.4 cloudpickle==3.1.3 omegaconf==2.4.0 antlr4-python3-runtime==4.9.3
fi
echo "razor-enhance helper ready in $ROOT"
