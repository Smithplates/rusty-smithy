# /// script
# requires-python = ">=3.11"
# dependencies = ["onnxruntime==1.32.0", "tokenizers==0.22.2", "numpy==2.4.1"]
# ///
"""Run with uv run --script crates/xtask/embed.py.

Read a JSON array of strings and return L2-normalized vectors in input order.
Use only the first 32,768 characters and then the first 512 tokens (including
special tokens) of each string to bound tokenizer and attention memory.
The local cache stores model assets and vectors under hashes of the inputs.
"""

import json
import os
import shutil
import sys
from contextlib import contextmanager
from hashlib import file_digest, sha256
from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.request import urlopen

import numpy as np
import onnxruntime as ort
from tokenizers import Tokenizer

REVISION = "516f4baf13dec4ddddda8631e019b5737c8bc250"
MODEL_URL = (
    f"https://huggingface.co/jinaai/jina-embeddings-v2-base-code/resolve/{REVISION}"
)
MODEL_SHA256 = "ed45870251c9f0cf656e78aab0d37a23489066df8a222bb1c8caf8a45f2cb16d"
TOKENIZER_SHA256 = "b01c78a902aa4facb2f47f95449f48e2f7bbfea5d2472ee2f6ce92323c6f86e5"
MAX_CHARS = 32_768
MAX_TOKENS = 512
# Bump the processing version if the embedding algorithm changes.
VECTOR_NAMESPACE = f"{REVISION}/mean-l2-v1-{MAX_CHARS}chars-{MAX_TOKENS}tokens"


@contextmanager
def atomic_write(path):
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    with NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        temporary = Path(stream.name)
        try:
            yield stream
            stream.close()
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)


def matches_digest(path, digest):
    try:
        with path.open("rb") as stream:
            return file_digest(stream, "sha256").hexdigest() == digest
    except FileNotFoundError:
        return False


def model_file(cache, name, digest):
    path = cache / "models" / digest / Path(name).name
    if not matches_digest(path, digest):
        with atomic_write(path) as stream:
            with urlopen(f"{MODEL_URL}/{name}?download=true", timeout=60) as response:
                shutil.copyfileobj(response, stream)
            stream.flush()
            if not matches_digest(Path(stream.name), digest):
                raise RuntimeError(f"SHA-256 mismatch for {name}")
    return path


class Embedder:
    def __init__(self, cache):
        model = model_file(cache, "onnx/model_quantized.onnx", MODEL_SHA256)
        tokenizer = model_file(cache, "tokenizer.json", TOKENIZER_SHA256)
        self.tokenizer = Tokenizer.from_file(str(tokenizer))
        self.tokenizer.enable_truncation(max_length=MAX_TOKENS, direction="right")
        options = ort.SessionOptions()
        options.intra_op_num_threads = 2
        self.session = ort.InferenceSession(
            str(model), sess_options=options, providers=["CPUExecutionProvider"]
        )

    def embed(self, text):
        tokens = self.tokenizer.encode(text[:MAX_CHARS])
        mask = np.asarray([tokens.attention_mask], dtype=np.int64)
        inputs = {
            "input_ids": np.asarray([tokens.ids], dtype=np.int64),
            "attention_mask": mask,
        }
        (hidden,) = self.session.run(["last_hidden_state"], inputs)
        weights = mask[0, :, None].astype(hidden.dtype)
        mean = (hidden[0] * weights).sum(axis=0) / weights.sum()
        return (mean / np.linalg.norm(mean)).tolist()


def main():
    try:
        texts = json.load(sys.stdin.buffer)
        if not isinstance(texts, list) or not all(
            isinstance(text, str) for text in texts
        ):
            raise ValueError
        keys = [sha256(text.encode("utf-8")).hexdigest() for text in texts]
    except ValueError:
        raise SystemExit("embed.py expects a JSON array of Unicode strings") from None

    cache_home = Path(os.environ.get("XDG_CACHE_HOME", ""))
    if not cache_home.is_absolute():
        cache_home = Path.home() / ".cache"
    cache = cache_home / "rusty-smithy"
    embedder = None
    vectors = []
    for text, key in zip(texts, keys):
        path = cache / "vectors" / VECTOR_NAMESPACE / f"{key}.json"
        try:
            vector = np.asarray(json.loads(path.read_bytes()), dtype=np.float32)
            if vector.shape != (768,) or not np.isclose(np.linalg.norm(vector), 1):
                raise ValueError
            vector = vector.tolist()
        except (FileNotFoundError, ValueError, TypeError):
            if embedder is None:
                embedder = Embedder(cache)
            vector = embedder.embed(text)
            with atomic_write(path) as stream:
                stream.write(json.dumps(vector, allow_nan=False).encode("ascii"))
        vectors.append(vector)
    print(json.dumps(vectors, allow_nan=False))


if __name__ == "__main__":
    main()
