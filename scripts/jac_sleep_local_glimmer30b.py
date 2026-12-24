#!/usr/bin/env python3
"""
JAC Local Sleep Engine (`jac_sleep_local_glimmer30b.py`)
========================================================
100% LOCAL ($0.00/night) 30B Catalyzed QLoRA continual learning on a single 24 GB GPU
(ROCm / CUDA + Triton) reading directly from the local `Muse-Glimmer-1.5-30B` Q4_K GGUF!

VRAM Budget on 24 GB GPU (52 layers, d=6656, 416 trunk matrices):
  - Frozen Q4_K gs=256 trunk (`qs` uint8 + `dm` fp16) : ~12.08 GiB
  - Frozen Q4_K `output.weight` (`lm_head`)           :  ~0.70 GiB (`token_embd` on CPU: 0 GiB VRAM)
  - Frozen FP16 FineWeb-Edu Catalyst Donor (`r=64`)   :  ~0.78 GiB (0 grads, 0 optimizer states)
  - Trainable BF16 Sleep LoRA (`r=32` or `r=64`)      :  ~0.39-1.56 GiB (weights + grads)
  - Reusable BF16 transient dequant workspace         :  ~0.25 GiB (zero fragmentation!)
  - CPU-offloaded FP32 AdamW (`m, v, master`)         :   0.00 GiB VRAM (~2.4-4.8 GB system RAM)
  - Checkpointed residuals + single-layer backward    :  ~1.5-2.5 GiB
  TOTAL PEAK VRAM                                     : ~15.1-17.0 GiB / 24.0 GiB!
"""

from __future__ import annotations

import argparse
import gc
import json
import math
import os
import re
import shutil
import sys
import time
from pathlib import Path
from typing import Any

import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F
from torch.utils.checkpoint import checkpoint as grad_checkpoint
import triton
import triton.language as tl


def _bootstrap_gguf_py() -> None:
    try:
        import gguf as _g  # noqa: F401
        return
    except Exception:
        pass
    cands: list[Path] = []
    env_p = os.environ.get("JAC_LLAMA_GGUF_PY", "").strip()
    if env_p:
        cands.append(Path(env_p).expanduser())
    which_srv = shutil.which("llama-server")
    if which_srv:
        p = Path(which_srv).resolve()
        for anc in p.parents:
            if (anc / "gguf-py" / "gguf").is_dir():
                cands.append(anc / "gguf-py")
                break
    cands.append(Path.home() / "llama.cpp" / "gguf-py")
    cfg_p = Path.home() / ".jac" / "config.json"
    if cfg_p.is_file():
        try:
            raw = cfg_p.read_text(encoding="utf-8", errors="ignore")
            for m in re.findall(r'["\'](/[^"\']+llama[^"\']*)["\']', raw):
                mp = Path(m)
                for anc in ([mp] + list(mp.parents)):
                    if (anc / "gguf-py" / "gguf").is_dir():
                        cands.append(anc / "gguf-py")
                        break
        except Exception:
            pass
    for c in cands:
        if c.is_dir() and str(c) not in sys.path:
            sys.path.insert(0, str(c))
            return


_bootstrap_gguf_py()
import gguf  # noqa: E402
from safetensors import safe_open  # noqa: E402
from safetensors.torch import save_file  # noqa: E402

# ── Muse Glimmer 1.5 30B Architectural Constants ────────────────────────────
NUM_LAYERS = 52
HIDDEN_SIZE = 6656
INTERMEDIATE_SIZE = 19968
NUM_HEADS = 32
NUM_KV_HEADS = 2
HEAD_DIM = 128
Q_DIM = NUM_HEADS * HEAD_DIM       # 4096
KV_DIM = NUM_KV_HEADS * HEAD_DIM   # 256
VOCAB_SIZE = 202048

RMS_NORM_EPS = 1e-5
POST_NORM_EPS = 1e-8
QK_SCALE_FACTOR = 3.87
ROPE_THETA = 500000.0
SWA_WINDOW = 2048
OUTPUT_MULTIPLIER = 0.19611613513818404  # 1 / sqrt(26)
FINAL_LOGIT_SOFTCAP = 20.0

FALLBACK_HF_TOKENIZER_REPO = "meta-models/Muse-Glimmer-1.5-30B-INT4"

LEAF_TO_GGUF: dict[str, str] = {
    "self_attn.q_proj": "attn_q.weight",
    "self_attn.k_proj": "attn_k.weight",
    "self_attn.v_proj": "attn_v.weight",
    "self_attn.gate_proj": "attn_gate.weight",
    "self_attn.o_proj": "attn_output.weight",
    "mlp.gate_proj": "ffn_gate.weight",
    "mlp.up_proj": "ffn_up.weight",
    "mlp.down_proj": "ffn_down.weight",
}

EXPECTED_SHAPES: dict[str, tuple[int, int]] = {
    "self_attn.q_proj": (Q_DIM, HIDDEN_SIZE),
    "self_attn.k_proj": (KV_DIM, HIDDEN_SIZE),
    "self_attn.v_proj": (KV_DIM, HIDDEN_SIZE),
    "self_attn.gate_proj": (Q_DIM, HIDDEN_SIZE),
    "self_attn.o_proj": (HIDDEN_SIZE, Q_DIM),
    "mlp.gate_proj": (INTERMEDIATE_SIZE, HIDDEN_SIZE),
    "mlp.up_proj": (INTERMEDIATE_SIZE, HIDDEN_SIZE),
    "mlp.down_proj": (HIDDEN_SIZE, INTERMEDIATE_SIZE),
}


def resolve_default_donor() -> Path:
    donors_dir = Path.home() / ".jac/sleep/donors"
    f16 = donors_dir / "glimmer15-fineweb-catalyst-r64-f16.safetensors"
    if f16.is_file():
        return f16
    legacy = donors_dir / "glimmer15_fineweb_catalyst_lora.safetensors"
    if legacy.is_file():
        return legacy
    return f16


def resolve_default_gguf() -> str:
    cfg_p = Path.home() / ".jac/config.json"
    if cfg_p.is_file():
        try:
            cfg = json.loads(cfg_p.read_text(encoding="utf-8"))
            cands: list[str] = []
            for k in ("lastModel", "defaultModel", "localModelPath", "strataModelPath"):
                v = str(cfg.get(k, "")).strip()
                if v.startswith("local:"):
                    v = v[len("local:") :].strip()
                if v:
                    cands.append(v)
            for raw in cands:
                p = Path(raw).expanduser()
                if p.is_file() and p.suffix.lower() == ".gguf":
                    return str(p)
                if p.is_file() and p.suffix.lower() == ".json":
                    try:
                        pack = json.loads(p.read_text(encoding="utf-8"))
                        for gk in ("gguf_path", "model_path", "trunk_gguf", "model"):
                            gv = str(pack.get(gk, "")).strip()
                            if gv and Path(gv).is_file():
                                return gv
                    except Exception:
                        pass
            for d in cfg.get("localExtraModelDirs", []):
                dp = Path(str(d)).expanduser()
                if dp.is_dir():
                    for g in sorted(dp.rglob("*Glimmer*Q4_K*.gguf")):
                        return str(g)
        except Exception:
            pass
    return ""


def resolve_tokenizer_source(cli_tok_dir: str | None, gguf_path: Path | None) -> str:
    if cli_tok_dir and Path(cli_tok_dir).expanduser().exists():
        return str(Path(cli_tok_dir).expanduser())
    if gguf_path:
        for parent in (gguf_path.parent, gguf_path.parent.parent):
            if (parent / "tokenizer.json").is_file():
                return str(parent)
            if (parent / "hf-tokenizer" / "tokenizer.json").is_file():
                return str(parent / "hf-tokenizer")
    cfg_p = Path.home() / ".jac/config.json"
    if cfg_p.is_file():
        try:
            cfg = json.loads(cfg_p.read_text(encoding="utf-8"))
            for v in (cfg.get("sleep", {}).get("hfBaseModel", ""), cfg.get("strataTokenizerDir", "")):
                s = str(v).strip()
                if s and (Path(s).expanduser().exists() or "/" in s):
                    return str(Path(s).expanduser()) if Path(s).expanduser().exists() else s
        except Exception:
            pass
    hf_hub = Path.home() / ".cache/huggingface/hub"
    if hf_hub.is_dir():
        for mdir in sorted(hf_hub.glob("models--*Muse-Glimmer*")):
            snaps = sorted((mdir / "snapshots").glob("*")) if (mdir / "snapshots").is_dir() else []
            for sp in reversed(snaps):
                if (sp / "tokenizer.json").is_file():
                    return str(sp)
    if cli_tok_dir:
        return cli_tok_dir
    return FALLBACK_HF_TOKENIZER_REPO


def vram_gib() -> float:
    return round(torch.cuda.memory_allocated() / (1024**3), 2)


def peak_vram_gib() -> float:
    return round(torch.cuda.max_memory_allocated() / (1024**3), 2)


# ── Triton Fused `Q4_K` (gs=256, sc=1, mn=1) -> BF16 Dequantizer ────────────
@triton.jit
def _dequant_q4k_gs256_kernel(
    qs_ptr,   # [n_blocks, 128] uint8
    d_ptr,    # [n_blocks] fp16
    m_ptr,    # [n_blocks] fp16
    out_ptr,  # [n_blocks, 256] bf16
    n_blocks,
    BLOCKS_PER_PROG: tl.constexpr,
):
    pid = tl.program_id(0)
    base_blk = pid * BLOCKS_PER_PROG
    offs_sub = tl.arange(0, 4)[:, None]   # 4 chunks of 64 weights
    offs_32 = tl.arange(0, 32)[None, :]   # 32 bytes per chunk

    for b_i in tl.static_range(BLOCKS_PER_PROG):
        blk = base_blk + b_i
        if blk < n_blocks:
            d = tl.load(d_ptr + blk).to(tl.float32)
            m = tl.load(m_ptr + blk).to(tl.float32)
            byte_idx = blk * 128 + offs_sub * 32 + offs_32
            packed = tl.load(qs_ptr + byte_idx).to(tl.int32)
            lo = (packed & 15).to(tl.float32) * d - m
            hi = ((packed >> 4) & 15).to(tl.float32) * d - m
            out_base = blk * 256 + offs_sub * 64 + offs_32
            tl.store(out_ptr + out_base, lo.to(tl.bfloat16))
            tl.store(out_ptr + out_base + 32, hi.to(tl.bfloat16))


# Single global reusable BF16 transient weight scratch buffer (253.5 MiB max!)
_GLOBAL_W_SCRATCH: torch.Tensor | None = None


def get_w_scratch(n_elems: int, device: torch.device) -> torch.Tensor:
    global _GLOBAL_W_SCRATCH
    max_needed = max(n_elems, INTERMEDIATE_SIZE * HIDDEN_SIZE)
    if _GLOBAL_W_SCRATCH is None or _GLOBAL_W_SCRATCH.numel() < max_needed or _GLOBAL_W_SCRATCH.device != device:
        _GLOBAL_W_SCRATCH = torch.empty(max_needed, dtype=torch.bfloat16, device=device)
    return _GLOBAL_W_SCRATCH[:n_elems]


def dequant_q4k_gs256_triton(
    qs: torch.Tensor,
    d: torch.Tensor,
    m: torch.Tensor,
    out_features: int,
    in_features: int,
) -> torch.Tensor:
    n_blocks = qs.shape[0]
    out_flat = get_w_scratch(out_features * in_features, qs.device)
    blocks_per_prog = 4
    grid = (triton.cdiv(n_blocks, blocks_per_prog),)
    _dequant_q4k_gs256_kernel[grid](
        qs, d, m, out_flat, n_blocks, BLOCKS_PER_PROG=blocks_per_prog, num_warps=4
    )
    return out_flat.view(out_features, in_features)


@triton.jit
def _dequant_q4k_general_kernel(
    blocks_ptr,  # [n_blocks, 144] uint8
    out_ptr,     # [n_blocks, 256] bf16
    n_blocks,
):
    """Bit-exact general GGUF Q4_K dequantizer (handles arbitrary 6-bit sub-block scales/mins for lm_head)."""
    blk = tl.program_id(0)
    if blk >= n_blocks:
        return
    base = blk * 144
    d_lo = tl.load(blocks_ptr + base + 0).to(tl.uint16)
    d_hi = tl.load(blocks_ptr + base + 1).to(tl.uint16)
    d_u16 = d_lo | (d_hi << 8)
    d = d_u16.to(tl.float16, bitcast=True).to(tl.float32)

    m_lo = tl.load(blocks_ptr + base + 2).to(tl.uint16)
    m_hi = tl.load(blocks_ptr + base + 3).to(tl.uint16)
    m_u16 = m_lo | (m_hi << 8)
    dmin = m_u16.to(tl.float16, bitcast=True).to(tl.float32)

    offs_32 = tl.arange(0, 32)
    for j in tl.static_range(4):
        if j < 2:
            k0 = 2 * j
            k1 = 2 * j + 1
            sc0 = (tl.load(blocks_ptr + base + 4 + k0).to(tl.int32) & 63).to(tl.float32)
            mn0 = (tl.load(blocks_ptr + base + 8 + k0).to(tl.int32) & 63).to(tl.float32)
            sc1 = (tl.load(blocks_ptr + base + 4 + k1).to(tl.int32) & 63).to(tl.float32)
            mn1 = (tl.load(blocks_ptr + base + 8 + k1).to(tl.int32) & 63).to(tl.float32)
        else:
            k0 = 2 * j - 4
            k1 = 2 * j + 1 - 4
            b4_0 = tl.load(blocks_ptr + base + 4 + k0).to(tl.int32)
            b8_0 = tl.load(blocks_ptr + base + 8 + k0).to(tl.int32)
            b12_0 = tl.load(blocks_ptr + base + 12 + k0).to(tl.int32)
            sc0 = ((b12_0 & 15) | ((b4_0 >> 2) & 48)).to(tl.float32)
            mn0 = ((b12_0 >> 4) | ((b8_0 >> 2) & 48)).to(tl.float32)

            b4_1 = tl.load(blocks_ptr + base + 4 + k1).to(tl.int32)
            b8_1 = tl.load(blocks_ptr + base + 8 + k1).to(tl.int32)
            b12_1 = tl.load(blocks_ptr + base + 12 + k1).to(tl.int32)
            sc1 = ((b12_1 & 15) | ((b4_1 >> 2) & 48)).to(tl.float32)
            mn1 = ((b12_1 >> 4) | ((b8_1 >> 2) & 48)).to(tl.float32)

        packed = tl.load(blocks_ptr + base + 16 + j * 32 + offs_32).to(tl.int32)
        lo = (packed & 15).to(tl.float32) * (d * sc0) - (dmin * mn0)
        hi = ((packed >> 4) & 15).to(tl.float32) * (d * sc1) - (dmin * mn1)
        out_base = blk * 256 + j * 64 + offs_32
        tl.store(out_ptr + out_base, lo.to(tl.bfloat16))
        tl.store(out_ptr + out_base + 32, hi.to(tl.bfloat16))


def dequant_q4k_general_triton_scratch(raw_blocks: torch.Tensor) -> torch.Tensor:
    """Dequantize `[N_rows, K // 256, 144]` uint8 Q4_K into the global reusable BF16 scratch buffer."""
    n_rows, n_b_per_row, _ = raw_blocks.shape
    n_blocks = n_rows * n_b_per_row
    in_features = n_b_per_row * 256
    out_flat = get_w_scratch(n_rows * in_features, raw_blocks.device)
    _dequant_q4k_general_kernel[(n_blocks,)](raw_blocks.reshape(-1), out_flat, n_blocks, num_warps=1)
    return out_flat.view(n_rows, in_features)


def dequant_q4k_general_torch(raw_blocks: torch.Tensor) -> torch.Tensor:
    """Bit-exact general GGUF Q4_K dequantizer on GPU or CPU for `token_embd`."""
    n_rows, n_b_per_row, _ = raw_blocks.shape
    nb = n_rows * n_b_per_row
    b = raw_blocks.reshape(nb, 144)
    d = b[:, 0:2].contiguous().view(torch.float16).float()
    dmin = b[:, 2:4].contiguous().view(torch.float16).float()
    sc_bytes = b[:, 4:16].to(torch.int32)
    d_b = sc_bytes[:, 0:4]
    m_b = sc_bytes[:, 4:8]
    md_b = sc_bytes[:, 8:12]
    sc = torch.cat([d_b & 63, (md_b & 15) | ((d_b >> 2) & 48)], dim=1).float()
    mn = torch.cat([m_b & 63, (md_b >> 4) | ((m_b >> 2) & 48)], dim=1).float()
    ds = (d * sc).unsqueeze(-1)
    dm = (dmin * mn).unsqueeze(-1)
    qs = b[:, 16:144].view(nb, 4, 32).to(torch.int32)
    lo = (qs & 15).float()
    hi = ((qs >> 4) & 15).float()
    q8 = torch.stack([lo, hi], dim=2).reshape(nb, 8, 32)
    w = (ds * q8 - dm).reshape(n_rows, n_b_per_row * 256)
    return w.to(torch.bfloat16)


def permute_rows_for_hf_rope_idx(out_features: int, n_heads: int) -> np.ndarray:
    """Exact row permutation inverting GGUF `_unpermute_for_rope` -> HF `rotate_half` order."""
    idx = np.arange(out_features, dtype=np.int64)
    return idx.reshape(n_heads, out_features // n_heads // 2, 2).transpose(0, 2, 1).reshape(out_features)


# ── Custom Autograd `CatalyzedQ4KLinear` ───────────────────────────────────
class _CatalyzedQ4KLinearFn(torch.autograd.Function):
    @staticmethod
    def forward(
        ctx,
        x: torch.Tensor,
        lora_a: torch.Tensor,
        lora_b: torch.Tensor,
        qs: torch.Tensor,
        d: torch.Tensor,
        m: torch.Tensor,
        cat_a: torch.Tensor | None,
        cat_b: torch.Tensor | None,
        cat_scale: float,
        task_scale: float,
        out_features: int,
        in_features: int,
    ) -> torch.Tensor:
        orig_shape = x.shape
        x2d = x.reshape(-1, in_features)
        w = dequant_q4k_gs256_triton(qs, d, m, out_features, in_features)
        y = F.linear(x2d, w)

        if cat_a is not None and cat_b is not None and cat_scale != 0.0:
            hc = F.linear(x2d, cat_a.to(x2d.dtype))
            y = y + F.linear(hc, cat_b.to(x2d.dtype)) * cat_scale

        h_task = F.linear(x2d, lora_a)
        y = y + F.linear(h_task, lora_b) * task_scale

        ctx.save_for_backward(x2d, h_task, lora_a, lora_b, qs, d, m)
        ctx.cat_a = cat_a
        ctx.cat_b = cat_b
        ctx.cat_scale = cat_scale
        ctx.task_scale = task_scale
        ctx.out_features = out_features
        ctx.in_features = in_features
        ctx.orig_shape = orig_shape
        return y.view(*orig_shape[:-1], out_features)

    @staticmethod
    def backward(ctx, grad_y: torch.Tensor):
        x2d, h_task, lora_a, lora_b, qs, d, m = ctx.saved_tensors
        cat_a = ctx.cat_a
        cat_b = ctx.cat_b
        cat_scale = ctx.cat_scale
        task_scale = ctx.task_scale
        out_features = ctx.out_features
        in_features = ctx.in_features

        gy2d = grad_y.reshape(-1, out_features)
        w = dequant_q4k_gs256_triton(qs, d, m, out_features, in_features)
        gx = torch.matmul(gy2d, w)

        if cat_a is not None and cat_b is not None and cat_scale != 0.0:
            gc_mid = torch.matmul(gy2d, cat_b.to(gy2d.dtype))
            gx = gx + torch.matmul(gc_mid, cat_a.to(gy2d.dtype)) * cat_scale

        gt_mid = torch.matmul(gy2d, lora_b) * task_scale
        gx = gx + torch.matmul(gt_mid, lora_a)

        grad_b = torch.matmul(gy2d.t(), h_task) * task_scale
        grad_a = torch.matmul(gt_mid.t(), x2d)

        return (
            gx.view(ctx.orig_shape),
            grad_a,
            grad_b,
            None, None, None, None, None, None, None, None, None,
        )


class CatalyzedQ4KLinear(nn.Module):
    def __init__(
        self,
        out_features: int,
        in_features: int,
        qs: torch.Tensor,
        d: torch.Tensor,
        m: torch.Tensor,
        rank: int = 64,
        alpha: float = 64.0,
        cat_a: torch.Tensor | None = None,
        cat_b: torch.Tensor | None = None,
        cat_scale: float = 1.0,
    ):
        super().__init__()
        self.out_features = out_features
        self.in_features = in_features
        self.rank = rank
        self.task_scale = float(alpha) / float(rank)
        self.cat_scale = float(cat_scale)
        self.register_buffer("qs", qs, persistent=False)
        self.register_buffer("d", d, persistent=False)
        self.register_buffer("m", m, persistent=False)
        if cat_a is not None and cat_b is not None:
            self.register_buffer("cat_a", cat_a, persistent=False)
            self.register_buffer("cat_b", cat_b, persistent=False)
        else:
            self.cat_a = None
            self.cat_b = None

        dev = qs.device
        a = torch.empty((rank, in_features), dtype=torch.bfloat16, device=dev)
        nn.init.kaiming_uniform_(a, a=math.sqrt(5.0))
        b = torch.zeros((out_features, rank), dtype=torch.bfloat16, device=dev)
        self.lora_A = nn.Parameter(a)
        self.lora_B = nn.Parameter(b)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return _CatalyzedQ4KLinearFn.apply(
            x,
            self.lora_A,
            self.lora_B,
            self.qs,
            self.d,
            self.m,
            self.cat_a,
            self.cat_b,
            self.cat_scale,
            self.task_scale,
            self.out_features,
            self.in_features,
        )


# ── Online Vocab-Tiled Softcapped CE Loss (Uses <=32 MiB extra VRAM!) ──────
class _Q4KChunkedSoftcapCEFn(torch.autograd.Function):
    @staticmethod
    def forward(ctx, hidden: torch.Tensor, lm_q4_blocks: torch.Tensor, labels: torch.Tensor, chunk_size: int = 256):
        n_tok = hidden.shape[0]
        n_vocab = lm_q4_blocks.shape[0]
        v_tile = 16384
        n_valid = (labels >= 0).sum().clamp(min=1)
        inv_cap = 1.0 / FINAL_LOGIT_SOFTCAP
        ce_scale = 1.0 / n_valid.float()

        total_nll = torch.zeros((), dtype=torch.float32, device=hidden.device)
        d_hidden = torch.zeros_like(hidden)

        for s in range(0, n_tok, chunk_size):
            e = min(n_tok, s + chunk_size)
            lbl_c = labels[s:e]
            vm = lbl_c >= 0
            if not vm.any():
                continue
            h_c = hidden[s:e]
            c_len = e - s
            m_max = torch.full((c_len,), -1e30, dtype=torch.float32, device=hidden.device)
            sum_exp = torch.zeros((c_len,), dtype=torch.float32, device=hidden.device)
            tgt_logit = torch.zeros((c_len,), dtype=torch.float32, device=hidden.device)

            for v0 in range(0, n_vocab, v_tile):
                v1 = min(n_vocab, v0 + v_tile)
                w_tile = dequant_q4k_general_triton_scratch(lm_q4_blocks[v0:v1])
                z_tile = F.linear(h_c, w_tile).float() * OUTPUT_MULTIPLIER
                logits_tile = FINAL_LOGIT_SOFTCAP * torch.tanh(z_tile * inv_cap)
                tile_max = logits_tile.max(dim=-1).values
                m_new = torch.maximum(m_max, tile_max)
                sum_exp = sum_exp * torch.exp(m_max - m_new) + torch.exp(logits_tile - m_new.unsqueeze(1)).sum(dim=-1)
                m_max = m_new

                in_tile = vm & (lbl_c >= v0) & (lbl_c < v1)
                if in_tile.any():
                    rel_lbl = (lbl_c - v0).clamp(min=0, max=v1 - v0 - 1)
                    picked = logits_tile.gather(1, rel_lbl.unsqueeze(1)).squeeze(1)
                    tgt_logit = torch.where(in_tile, picked, tgt_logit)

            lse_c = m_max + torch.log(sum_exp.clamp(min=1e-30))
            lp_c = (tgt_logit - lse_c) * vm.float()
            total_nll = total_nll - lp_c.sum()

            dh_acc = torch.zeros((c_len, HIDDEN_SIZE), dtype=torch.float32, device=hidden.device)
            row_idx = torch.arange(c_len, device=hidden.device)
            for v0 in range(0, n_vocab, v_tile):
                v1 = min(n_vocab, v0 + v_tile)
                w_tile = dequant_q4k_general_triton_scratch(lm_q4_blocks[v0:v1])
                z_tile = F.linear(h_c, w_tile).float() * OUTPUT_MULTIPLIER
                t_tile = torch.tanh(z_tile * inv_cap)
                logits_tile = FINAL_LOGIT_SOFTCAP * t_tile
                probs_tile = torch.exp(logits_tile - lse_c.unsqueeze(1))

                in_tile = vm & (lbl_c >= v0) & (lbl_c < v1)
                if in_tile.any():
                    hit_rows = row_idx[in_tile]
                    hit_cols = lbl_c[in_tile] - v0
                    probs_tile[hit_rows, hit_cols] -= 1.0

                jac = (1.0 - t_tile * t_tile) * (OUTPUT_MULTIPLIER * ce_scale * vm.float().unsqueeze(1))
                probs_tile.mul_(jac)
                dh_acc.add_(torch.matmul(probs_tile.to(torch.bfloat16), w_tile).float())

            d_hidden[s:e] = dh_acc.to(hidden.dtype)

        loss = total_nll / n_valid.float()
        ctx.save_for_backward(d_hidden)
        return loss

    @staticmethod
    def backward(ctx, grad_loss: torch.Tensor):
        (d_hidden,) = ctx.saved_tensors
        return d_hidden * grad_loss.to(d_hidden.dtype), None, None, None


# ── Bit-Exact Local `MuseGlimmerQ4KModel` ──────────────────────────────────
def rms_norm_scaleless(x: torch.Tensor, eps: float = RMS_NORM_EPS) -> torch.Tensor:
    xf = x.float()
    return (xf * torch.rsqrt(xf.pow(2).mean(dim=-1, keepdim=True) + eps)).to(x.dtype)


class FoldedRMSNorm(nn.Module):
    """GGUF already folds `+1.0` into layer norms (`conversion/muse_glimmer.py:32`), so `shift=0.0`."""

    def __init__(self, weight_bf16: torch.Tensor, eps: float):
        super().__init__()
        self.eps = eps
        self.register_buffer("weight", weight_bf16, persistent=False)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        xf = x.float()
        normed = xf * torch.rsqrt(xf.pow(2).mean(dim=-1, keepdim=True) + self.eps)
        return (normed * self.weight.float()).to(x.dtype)


def apply_rotate_half_rope(q: torch.Tensor, k: torch.Tensor, cos: torch.Tensor, sin: torch.Tensor):
    orig = q.dtype
    c = cos.unsqueeze(2)
    s = sin.unsqueeze(2)
    qf, kf = q.float(), k.float()
    half = qf.shape[-1] // 2
    q_rot = torch.cat([-qf[..., half:], qf[..., :half]], dim=-1)
    k_rot = torch.cat([-kf[..., half:], kf[..., :half]], dim=-1)
    return (qf * c + q_rot * s).to(orig), (kf * c + k_rot * s).to(orig)


class LocalGlimmerLayer(nn.Module):
    def __init__(
        self,
        layer_idx: int,
        norms: dict[str, torch.Tensor],
        linears: dict[str, CatalyzedQ4KLinear],
    ):
        super().__init__()
        self.layer_idx = layer_idx
        self.is_swa = (layer_idx % 4 != 3)
        self.input_layernorm = FoldedRMSNorm(norms["attn_norm"], RMS_NORM_EPS)
        self.post_attention_layernorm = FoldedRMSNorm(norms["post_attention_norm"], POST_NORM_EPS)
        self.pre_feedforward_layernorm = FoldedRMSNorm(norms["ffn_norm"], RMS_NORM_EPS)
        self.post_feedforward_layernorm = FoldedRMSNorm(norms["post_ffw_norm"], POST_NORM_EPS)

        self.q_proj = linears["self_attn.q_proj"]
        self.k_proj = linears["self_attn.k_proj"]
        self.v_proj = linears["self_attn.v_proj"]
        self.attn_gate = linears["self_attn.gate_proj"]
        self.o_proj = linears["self_attn.o_proj"]
        self.mlp_gate = linears["mlp.gate_proj"]
        self.mlp_up = linears["mlp.up_proj"]
        self.mlp_down = linears["mlp.down_proj"]

    def forward(self, x: torch.Tensor, rope_cos: torch.Tensor | None, rope_sin: torch.Tensor | None) -> torch.Tensor:
        h = self.input_layernorm(x)
        bsz, seq_len, _ = h.shape
        q = self.q_proj(h).view(bsz, seq_len, NUM_HEADS, HEAD_DIM)
        k = self.k_proj(h).view(bsz, seq_len, NUM_KV_HEADS, HEAD_DIM)
        v = self.v_proj(h).view(bsz, seq_len, NUM_KV_HEADS, HEAD_DIM)

        q = (rms_norm_scaleless(q, RMS_NORM_EPS).float() * QK_SCALE_FACTOR).to(h.dtype)
        k = rms_norm_scaleless(k, RMS_NORM_EPS)
        if self.is_swa and rope_cos is not None and rope_sin is not None:
            q, k = apply_rotate_half_rope(q, k, rope_cos, rope_sin)

        qh = q.transpose(1, 2)
        kh = k.transpose(1, 2)
        vh = v.transpose(1, 2)

        if (not self.is_swa) or seq_len <= SWA_WINDOW:
            sdpa_h = F.scaled_dot_product_attention(qh, kh, vh, is_causal=True, enable_gqa=True)
        else:
            q_pos = torch.arange(seq_len, device=h.device).unsqueeze(1)
            k_pos = torch.arange(seq_len, device=h.device).unsqueeze(0)
            diff = q_pos - k_pos
            allow = ((diff >= 0) & (diff < SWA_WINDOW)).unsqueeze(0).unsqueeze(0)
            sdpa_h = F.scaled_dot_product_attention(qh, kh, vh, attn_mask=allow, enable_gqa=True)

        sdpa_flat = sdpa_h.transpose(1, 2).contiguous().view(bsz, seq_len, Q_DIM)
        gate = torch.sigmoid(self.attn_gate(h).float()).to(h.dtype)
        attn_out = self.o_proj(sdpa_flat * gate)
        x = x + self.post_attention_layernorm(attn_out)

        fh = self.pre_feedforward_layernorm(x)
        ffn_out = self.mlp_down(F.silu(self.mlp_gate(fh)) * self.mlp_up(fh))
        x = x + self.post_feedforward_layernorm(ffn_out)
        return x


class LocalGlimmer30BSleepModel(nn.Module):
    def __init__(
        self,
        gguf_path: Path,
        donor_path: Path | None,
        rank: int = 64,
        alpha: float = 64.0,
        device: torch.device = torch.device("cuda"),
        resume_lora: Path | None = None,
    ):
        super().__init__()
        self.device = device
        self.rank = rank
        self.alpha = alpha
        t0 = time.time()
        print(f"[local-sleep] Loading Q4_K GGUF directly to GPU: {gguf_path.name}", flush=True)

        reader = gguf.GGUFReader(str(gguf_path))
        tmap = {t.name: t for t in reader.tensors}

        embd_t = tmap["token_embd.weight"]
        self.embd_q4_cpu = torch.from_numpy(
            np.array(embd_t.data, copy=True).reshape(VOCAB_SIZE, HIDDEN_SIZE // 256, 144)
        )

        out_t = tmap["output.weight"]
        self.lm_head_q4_gpu = torch.from_numpy(
            np.array(out_t.data, copy=True).reshape(VOCAB_SIZE, HIDDEN_SIZE // 256, 144)
        ).to(device)

        out_norm = torch.from_numpy(np.array(tmap["output_norm.weight"].data, copy=True)).to(device=device, dtype=torch.bfloat16)
        self.norm = FoldedRMSNorm(out_norm, RMS_NORM_EPS)

        inv_freq = 1.0 / (ROPE_THETA ** (torch.arange(0, HEAD_DIM, 2, dtype=torch.float32, device=device) / float(HEAD_DIM)))
        self.register_buffer("inv_freq", inv_freq, persistent=False)

        q_perm = permute_rows_for_hf_rope_idx(Q_DIM, NUM_HEADS)
        k_perm = permute_rows_for_hf_rope_idx(KV_DIM, NUM_KV_HEADS)

        donor_f = safe_open(str(donor_path), framework="pt", device="cpu") if (donor_path and donor_path.is_file()) else None
        resume_f = safe_open(str(resume_lora), framework="pt", device="cpu") if (resume_lora and resume_lora.is_file()) else None

        layers: list[LocalGlimmerLayer] = []
        self.named_loras: list[tuple[str, CatalyzedQ4KLinear]] = []

        for i in range(NUM_LAYERS):
            norms = {
                "attn_norm": torch.from_numpy(np.array(tmap[f"blk.{i}.attn_norm.weight"].data, copy=True)).to(device, torch.bfloat16),
                "post_attention_norm": torch.from_numpy(np.array(tmap[f"blk.{i}.post_attention_norm.weight"].data, copy=True)).to(device, torch.bfloat16),
                "ffn_norm": torch.from_numpy(np.array(tmap[f"blk.{i}.ffn_norm.weight"].data, copy=True)).to(device, torch.bfloat16),
                "post_ffw_norm": torch.from_numpy(np.array(tmap[f"blk.{i}.post_ffw_norm.weight"].data, copy=True)).to(device, torch.bfloat16),
            }
            linears: dict[str, CatalyzedQ4KLinear] = {}
            for leaf, gguf_suf in LEAF_TO_GGUF.items():
                out_f, in_f = EXPECTED_SHAPES[leaf]
                t = tmap[f"blk.{i}.{gguf_suf}"]
                raw = np.array(t.data, copy=False).reshape(out_f, in_f // 256, 144)
                if leaf == "self_attn.q_proj":
                    raw = raw[q_perm]
                elif leaf == "self_attn.k_proj":
                    raw = raw[k_perm]
                flat = raw.reshape(-1, 144)
                d_np = np.ascontiguousarray(flat[:, 0:2]).view(np.float16).reshape(-1)
                m_np = np.ascontiguousarray(flat[:, 2:4]).view(np.float16).reshape(-1)
                qs_np = np.ascontiguousarray(flat[:, 16:144])

                d_t = torch.from_numpy(d_np.copy()).to(device)
                m_t = torch.from_numpy(m_np.copy()).to(device)
                qs_t = torch.from_numpy(qs_np.copy()).to(device)

                mod_key = f"layers.{i}.{leaf}"
                cat_a = cat_b = None
                cat_sc = 1.0
                if donor_f is not None and f"{mod_key}.lora_A" in donor_f.keys():
                    cat_a = donor_f.get_tensor(f"{mod_key}.lora_A").to(device=device, dtype=torch.float16)
                    cat_b = donor_f.get_tensor(f"{mod_key}.lora_B").to(device=device, dtype=torch.float16)
                    if f"{mod_key}.scale" in donor_f.keys():
                        cat_sc = float(donor_f.get_tensor(f"{mod_key}.scale").item())

                lin = CatalyzedQ4KLinear(
                    out_f, in_f, qs_t, d_t, m_t, rank=rank, alpha=alpha,
                    cat_a=cat_a, cat_b=cat_b, cat_scale=cat_sc,
                )
                if resume_f is not None and f"{mod_key}.lora_A" in resume_f.keys():
                    with torch.no_grad():
                        lin.lora_A.copy_(resume_f.get_tensor(f"{mod_key}.lora_A").to(device=device, dtype=torch.bfloat16))
                        lin.lora_B.copy_(resume_f.get_tensor(f"{mod_key}.lora_B").to(device=device, dtype=torch.bfloat16))
                linears[leaf] = lin
                self.named_loras.append((mod_key, lin))

            layers.append(LocalGlimmerLayer(i, norms, linears))

        self.layers = nn.ModuleList(layers)
        if donor_f is not None:
            del donor_f
        if resume_f is not None:
            del resume_f
        gc.collect()
        print(
            f"[local-sleep] Ready in {time.time() - t0:.1f}s | VRAM={vram_gib():.2f} GiB | "
            f"donor={'ON' if donor_path and donor_path.is_file() else 'OFF'} | rank={rank}",
            flush=True,
        )

    def embed_cpu_to_gpu(self, input_ids_cpu: torch.Tensor) -> torch.Tensor:
        flat_ids = input_ids_cpu.reshape(-1)
        blocks = self.embd_q4_cpu.index_select(0, flat_ids)
        emb = dequant_q4k_general_torch(blocks).to(self.device)
        return emb.view(1, flat_ids.numel(), HIDDEN_SIZE)

    def forward_loss(self, input_ids_cpu: torch.Tensor, labels_gpu: torch.Tensor) -> torch.Tensor:
        seq_len = input_ids_cpu.shape[1]
        x = self.embed_cpu_to_gpu(input_ids_cpu)
        x = rms_norm_scaleless(x, RMS_NORM_EPS)
        x = x.detach().requires_grad_(True)

        pos = torch.arange(seq_len, device=self.device, dtype=torch.float32).unsqueeze(0)
        freqs = torch.einsum("bt,d->btd", pos, self.inv_freq)
        emb = torch.cat([freqs, freqs], dim=-1)
        rope_cos, rope_sin = emb.cos(), emb.sin()

        for idx, layer in enumerate(self.layers):
            c_arg = rope_cos if (idx % 4 != 3) else None
            s_arg = rope_sin if (idx % 4 != 3) else None
            x = grad_checkpoint(layer, x, c_arg, s_arg, use_reentrant=False)

        h_final = self.norm(x).squeeze(0)
        return _Q4KChunkedSoftcapCEFn.apply(h_final[:-1], self.lm_head_q4_gpu, labels_gpu[1:], 256)

    def reset_or_load_lora(self, resume_lora: Path | None = None) -> None:
        """Reset trainable (lora_A, lora_B) in-place so multiple project LoRAs train from one 30B GPU load."""
        resume_f = (
            safe_open(str(resume_lora), framework="pt", device="cpu")
            if (resume_lora and resume_lora.is_file())
            else None
        )
        with torch.no_grad():
            for mod_key, lin in self.named_loras:
                lin.lora_A.grad = None
                lin.lora_B.grad = None
                if resume_f is not None and f"{mod_key}.lora_A" in resume_f.keys():
                    ga = resume_f.get_tensor(f"{mod_key}.lora_A")
                    gb = resume_f.get_tensor(f"{mod_key}.lora_B")
                    if ga.shape == lin.lora_A.shape and gb.shape == lin.lora_B.shape:
                        lin.lora_A.copy_(ga.to(device=self.device, dtype=torch.bfloat16))
                        lin.lora_B.copy_(gb.to(device=self.device, dtype=torch.bfloat16))
                        continue
                nn.init.kaiming_uniform_(lin.lora_A, a=math.sqrt(5.0))
                lin.lora_B.zero_()
        if resume_f is not None:
            del resume_f

    def save_sleep_lora_safetensors(self, out_path: Path) -> float:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        tensors: dict[str, torch.Tensor] = {}
        frob_sq = 0.0
        with torch.no_grad():
            for mod_key, lin in self.named_loras:
                a_f = lin.lora_A.detach().float().cpu()
                b_f = lin.lora_B.detach().float().cpu()
                sc = float(lin.task_scale)
                tensors[f"{mod_key}.lora_A"] = a_f.contiguous()
                tensors[f"{mod_key}.lora_B"] = b_f.contiguous()
                tensors[f"{mod_key}.scale"] = torch.tensor([sc], dtype=torch.float32)
                btb = b_f.t() @ b_f
                aat = a_f @ a_f.t()
                frob_sq += float((btb * aat).sum().item()) * (sc * sc)
        tmp = out_path.with_suffix(".safetensors.tmp")
        save_file(tensors, str(tmp))
        tmp.replace(out_path)
        return math.sqrt(max(frob_sq, 0.0))


# ── CPU-Offloaded FP32 AdamW (0.00 GiB VRAM for optimizer states!) ─────────
class CpuOffloadAdamW:
    def __init__(self, params: list[nn.Parameter], lr: float = 2.5e-5, weight_decay: float = 0.01, beta1: float = 0.9, beta2: float = 0.95, eps: float = 1e-8):
        self.params = params
        self.lr = lr
        self.wd = weight_decay
        self.beta1 = beta1
        self.beta2 = beta2
        self.eps = eps
        self.step_num = 0
        self.master = [p.detach().float().cpu() for p in params]
        self.exp_avg = [torch.zeros_like(m) for m in self.master]
        self.exp_avg_sq = [torch.zeros_like(m) for m in self.master]

    def zero_grad(self) -> None:
        for p in self.params:
            p.grad = None

    @torch.no_grad()
    def step(self, lr: float | None = None, max_grad_norm: float = 1.0) -> float:
        self.step_num += 1
        cur_lr = self.lr if lr is None else lr
        norm_sq = 0.0
        for p in self.params:
            if p.grad is not None:
                norm_sq += float(p.grad.float().pow(2).sum().item())
        gnorm = math.sqrt(max(norm_sq, 0.0))
        if not math.isfinite(gnorm) or gnorm == 0.0:
            self.zero_grad()
            return gnorm
        clip = min(1.0, max_grad_norm / (gnorm + 1e-6))

        bc1 = 1.0 - (self.beta1 ** self.step_num)
        bc2 = 1.0 - (self.beta2 ** self.step_num)
        step_size = cur_lr / bc1
        inv_sqrt_bc2 = 1.0 / math.sqrt(bc2)

        for p, master, m1, m2 in zip(self.params, self.master, self.exp_avg, self.exp_avg_sq):
            if p.grad is None:
                continue
            g = p.grad.detach().float().cpu()
            if clip < 1.0:
                g.mul_(clip)
            if self.wd > 0.0:
                master.mul_(1.0 - cur_lr * self.wd)
            m1.mul_(self.beta1).add_(g, alpha=1.0 - self.beta1)
            m2.mul_(self.beta2).addcmul_(g, g, value=1.0 - self.beta2)
            denom = m2.sqrt().mul_(inv_sqrt_bc2).add_(self.eps)
            master.addcdiv_(m1, denom, value=-step_size)
            p.copy_(master.to(device=p.device, dtype=p.dtype))
            p.grad = None
        return gnorm


def load_tokenizer(tok_src: str):
    from transformers import AutoTokenizer
    is_local = Path(tok_src).exists()
    try:
        return AutoTokenizer.from_pretrained(tok_src, local_files_only=is_local)
    except Exception:
        return AutoTokenizer.from_pretrained(tok_src)


def tokenize_trace_row(tok: Any, row: dict[str, Any], max_len: int = 2048) -> tuple[torch.Tensor, torch.Tensor] | None:
    msgs = row.get("messages")
    if not msgs or not isinstance(msgs, list):
        return None
    clean_msgs = []
    for m in msgs:
        role = m.get("role", "")
        if role not in ("system", "user", "assistant", "tool"):
            continue
        cm: dict[str, Any] = {"role": role, "content": m.get("content") or ""}
        if m.get("reasoning_content"):
            cm["reasoning_content"] = m["reasoning_content"]
        if m.get("tool_calls"):
            cm["tool_calls"] = m["tool_calls"]
        if m.get("name") and role == "tool":
            cm["name"] = m["name"]
        clean_msgs.append(cm)
    if len(clean_msgs) < 2:
        return None

    last_asst = max((i for i, m in enumerate(clean_msgs) if m["role"] == "assistant"), default=-1)
    if last_asst <= 0:
        return None

    try:
        full_str = tok.apply_chat_template(clean_msgs[: last_asst + 1], tokenize=False, add_generation_prompt=False)
        pref_str = tok.apply_chat_template(clean_msgs[:last_asst], tokenize=False, add_generation_prompt=True)
    except Exception:
        u_txt = "\n".join(str(m.get("content", "")) for m in clean_msgs[:last_asst] if m["role"] == "user")
        a_txt = str(clean_msgs[last_asst].get("content", ""))
        pref_str = tok.apply_chat_template([{"role": "user", "content": u_txt}], tokenize=False, add_generation_prompt=True)
        full_str = pref_str + a_txt + "<|eot|>"

    full_ids = tok.encode(full_str, add_special_tokens=False)
    pref_ids = tok.encode(pref_str, add_special_tokens=False)
    if len(full_ids) < 16 or len(pref_ids) >= len(full_ids) - 4:
        return None
    if len(full_ids) > max_len:
        full_ids = full_ids[:max_len]
    if len(pref_ids) >= len(full_ids) - 4:
        return None

    ids_t = torch.tensor([full_ids], dtype=torch.long)
    lbl_t = torch.tensor(full_ids, dtype=torch.long)
    lbl_t[: len(pref_ids)] = -100
    return ids_t, lbl_t


def run_self_test(gguf_path: Path, donor_path: Path, tok_src: str, rank: int = 64, seq_len: int = 1024) -> None:
    print("=== JAC LOCAL 30B SLEEP ENGINE SELF-TEST ===", flush=True)
    device = torch.device("cuda")
    torch.cuda.reset_peak_memory_stats()

    reader = gguf.GGUFReader(str(gguf_path))
    t0 = [t for t in reader.tensors if t.name == "blk.0.attn_k.weight"][0]
    raw_np = np.array(t0.data, copy=False).reshape(-1, 144)
    ref_fp32 = gguf.quants.Q4_K.dequantize_blocks(raw_np).reshape(KV_DIM, HIDDEN_SIZE)
    d_t = torch.from_numpy(np.ascontiguousarray(raw_np[:, 0:2]).view(np.float16).reshape(-1).copy()).to(device)
    m_t = torch.from_numpy(np.ascontiguousarray(raw_np[:, 2:4]).view(np.float16).reshape(-1).copy()).to(device)
    qs_t = torch.from_numpy(np.ascontiguousarray(raw_np[:, 16:144]).copy()).to(device)
    got_bf16 = dequant_q4k_gs256_triton(qs_t, d_t, m_t, KV_DIM, HIDDEN_SIZE).float().cpu().numpy()
    ref_bf16 = torch.from_numpy(ref_fp32).to(torch.bfloat16).float().numpy()
    max_diff = float(np.max(np.abs(got_bf16 - ref_bf16)))
    print(f"[check-1] Triton Q4_K gs=256 vs gguf.quants.Q4_K max_abs_diff = {max_diff:.6f}", flush=True)
    assert max_diff == 0.0, f"Triton dequant mismatch: {max_diff}"

    t_out = [t for t in reader.tensors if t.name == "output.weight"][0]
    raw_out = np.array(t_out.data, copy=False).reshape(VOCAB_SIZE, HIDDEN_SIZE // 256, 144)[:256]
    ref_out = torch.from_numpy(
        gguf.quants.Q4_K.dequantize_blocks(raw_out.reshape(-1, 144)).reshape(256, HIDDEN_SIZE)
    ).to(torch.bfloat16).float().numpy()
    got_out = dequant_q4k_general_triton_scratch(torch.from_numpy(raw_out.copy()).to(device)).float().cpu().numpy()
    max_diff_gen = float(np.max(np.abs(got_out - ref_out)))
    print(f"[check-1b] Triton general Q4_K (lm_head) max_abs_diff = {max_diff_gen:.6f}", flush=True)
    assert max_diff_gen == 0.0, f"Triton general Q4_K mismatch: {max_diff_gen}"

    model = LocalGlimmer30BSleepModel(gguf_path, donor_path, rank=rank, alpha=float(rank), device=device)
    tok = load_tokenizer(tok_src)

    sample_prompt = (
        "Write a clean C99 function for SAMD21 SERCOM0 USART initialization at 115200 baud "
        "using 48 MHz GCLK0, polling SYNCBUSY before enabling CTRLA.ENABLE."
    )
    sample_answer = (
        "```c\n"
        "#include <stdint.h>\n"
        "void sercom0_usart_init(volatile uint32_t *ctrla, volatile uint32_t *baud, volatile uint32_t *syncbusy) {\n"
        "    *ctrla = (1u << 0); // SWRST\n"
        "    while (*syncbusy & (1u << 0)) {}\n"
        "    *ctrla = (1u << 2) | (1u << 30); // MODE=USART_INT_CLK, DORD=LSB\n"
        "    *baud = 63019u; // 115200 baud @ 48 MHz\n"
        "    *ctrla |= (1u << 1); // ENABLE\n"
        "    while (*syncbusy & (1u << 1)) {}\n"
        "}\n"
        "```\n"
    )
    pad_note = ("\n// Register map note: CTRLA=0x00, CTRLB=0x04, BAUD=0x0C, SYNCBUSY=0x1C.\n") * 40
    pref_str = tok.apply_chat_template(
        [{"role": "user", "content": sample_prompt + pad_note}],
        tokenize=False,
        add_generation_prompt=True,
        reasoning_effort="low",
    )
    full_str = pref_str + "<|channel|>thought\nCompute fractional BAUD = 65536*(1 - 16*115200/48000000) = 63019.<|channel|>final\n" + sample_answer + "<|eot|>"
    pref_ids = tok.encode(pref_str, add_special_tokens=False)
    full_ids = tok.encode(full_str, add_special_tokens=False)[:seq_len]
    ids_cpu = torch.tensor([full_ids], dtype=torch.long)
    lbl_gpu = torch.tensor(full_ids, dtype=torch.long, device=device)
    lbl_gpu[: min(len(pref_ids), len(full_ids) - 16)] = -100
    t_len = ids_cpu.shape[1]
    n_sup = int((lbl_gpu >= 0).sum().item())

    params = [p for _, lin in model.named_loras for p in (lin.lora_A, lin.lora_B)]
    opt = CpuOffloadAdamW(params, lr=5e-5, weight_decay=0.01)

    losses = []
    step_times = []
    for step in range(3):
        ts = time.time()
        loss = model.forward_loss(ids_cpu, lbl_gpu)
        loss.backward()
        gnorm = opt.step()
        torch.cuda.synchronize()
        dt = time.time() - ts
        lv = float(loss.item())
        losses.append(lv)
        step_times.append(dt)
        print(
            f"[step {step+1}/3] seq_len={t_len} (sup={n_sup}) | loss={lv:.4f} | gnorm={gnorm:.3f} | "
            f"step={dt:.2f}s ({t_len/dt:.1f} tok/s) | VRAM={vram_gib():.2f} / peak={peak_vram_gib():.2f} GiB",
            flush=True,
        )

    assert losses[-1] < losses[0], f"Expected loss drop on self-test, got {losses}"
    tmp_st = Path("/tmp/jac_sleep_local_selftest.safetensors")
    tmp_gguf = Path("/tmp/jac_sleep_local_selftest.gguf")
    frob = model.save_sleep_lora_safetensors(tmp_st)

    import importlib.machinery
    import importlib.util
    cli_cand = Path(__file__).resolve().parent / "jac-sleep"
    if not cli_cand.is_file():
        cli_cand = Path.home() / ".jac/bin/jac-sleep"
    loader = importlib.machinery.SourceFileLoader("jac_sleep_cli", str(cli_cand))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    conv = mod.convert_safetensors_lora_to_gguf(tmp_st, tmp_gguf, dtype="f16", arch="muse-glimmer")
    tmp_st.unlink(missing_ok=True)
    tmp_gguf.unlink(missing_ok=True)

    summary = {
        "ok": True,
        "gpu": torch.cuda.get_device_name(0),
        "rank": rank,
        "seq_len": t_len,
        "losses": [round(x, 4) for x in losses],
        "avg_step_s": round(sum(step_times) / len(step_times), 2),
        "train_tok_s": round(t_len / (sum(step_times) / len(step_times)), 1),
        "peak_vram_gib": peak_vram_gib(),
        "frob_norm": round(frob, 4),
        "gguf_size_mb": conv["size_mb"],
    }
    print("\nSELF-TEST PASSED:\n" + json.dumps(summary, indent=2), flush=True)


def _train_single_job_on_loaded_model(
    model: LocalGlimmer30BSleepModel,
    tok: Any,
    dataset_path: Path,
    out_st: Path,
    epochs: int,
    grad_accum: int,
    lr: float,
    max_len: int,
    resume_lora: Path | None = None,
    tag: str = "global",
) -> dict[str, Any]:
    device = model.device
    rows = [json.loads(l) for l in dataset_path.read_text(encoding="utf-8").splitlines() if l.strip()]
    samples: list[tuple[torch.Tensor, torch.Tensor]] = []
    for r in rows:
        item = tokenize_trace_row(tok, r, max_len=max_len)
        if item is not None:
            samples.append(item)
    if not samples:
        raise RuntimeError(f"[{tag}] No valid supervised traces tokenized from {dataset_path}")

    model.reset_or_load_lora(resume_lora)
    params = [p for _, lin in model.named_loras for p in (lin.lora_A, lin.lora_B)]
    opt = CpuOffloadAdamW(params, lr=lr, weight_decay=0.01)

    total_micro = len(samples) * epochs
    ga = max(1, min(grad_accum, len(samples)))
    total_opt_steps = max(1, math.ceil(total_micro / ga))
    warmup_steps = max(1, int(0.1 * total_opt_steps))

    t_start = time.time()
    micro = 0
    opt_step = 0
    last_loss = 0.0
    rng = np.random.default_rng(42)

    for ep in range(epochs):
        order = rng.permutation(len(samples)).tolist()
        for idx in order:
            ids_cpu, lbl_cpu = samples[idx]
            lbl_gpu = lbl_cpu.to(device)
            loss = model.forward_loss(ids_cpu, lbl_gpu) / float(ga)
            loss.backward()
            last_loss = float(loss.item()) * float(ga)
            micro += 1
            if micro % ga == 0 or micro == total_micro:
                opt_step += 1
                if opt_step <= warmup_steps:
                    cur_lr = lr * (opt_step / float(warmup_steps))
                else:
                    prog = (opt_step - warmup_steps) / max(1.0, float(total_opt_steps - warmup_steps))
                    cur_lr = lr * 0.5 * (1.0 + math.cos(math.pi * min(1.0, prog)))
                gnorm = opt.step(lr=cur_lr)
                print(
                    f"[{tag} ep {ep+1}/{epochs} step {opt_step}/{total_opt_steps}] "
                    f"loss={last_loss:.4f} lr={cur_lr:.2e} gnorm={gnorm:.3f} peak_vram={peak_vram_gib():.2f} GiB",
                    flush=True,
                )

    frob = model.save_sleep_lora_safetensors(out_st)
    del opt
    gc.collect()
    return {
        "ok": True,
        "project": tag,
        "samples": len(samples),
        "epochs": epochs,
        "opt_steps": opt_step,
        "final_loss": round(last_loss, 4),
        "frob_norm": round(frob, 4),
        "peak_vram_gib": peak_vram_gib(),
        "elapsed_s": round(time.time() - t_start, 2),
        "out_safetensors": str(out_st),
    }


def run_local_sleep_train(args: argparse.Namespace) -> dict[str, Any]:
    device = torch.device("cuda")
    torch.cuda.reset_peak_memory_stats()
    if not args.gguf:
        raise SystemExit("Pass --gguf <path-to-Muse-Glimmer-1.5-Q4_K.gguf> or configure a local GGUF in ~/.jac/config.json")
    gguf_path = Path(args.gguf).expanduser()
    tok_src = resolve_tokenizer_source(args.tok_dir, gguf_path)
    tok = load_tokenizer(tok_src)
    donor_path = Path(args.donor).expanduser() if args.donor else None

    if args.batch_manifest:
        jobs = json.loads(Path(args.batch_manifest).read_text(encoding="utf-8"))
        if not jobs:
            return {"ok": True, "jobs": []}
        model = LocalGlimmer30BSleepModel(
            gguf_path, donor_path, rank=args.rank, alpha=float(args.rank), device=device, resume_lora=None
        )
        out_jobs = []
        for job in jobs:
            res = _train_single_job_on_loaded_model(
                model=model,
                tok=tok,
                dataset_path=Path(job["dataset"]),
                out_st=Path(job["out_safetensors"]),
                epochs=int(job.get("epochs", args.epochs)),
                grad_accum=int(job.get("grad_accum", args.grad_accum)),
                lr=float(job.get("lr", args.lr)),
                max_len=int(job.get("max_len", args.max_len)),
                resume_lora=Path(job["resume_lora"]) if job.get("resume_lora") else None,
                tag=str(job.get("slug", "project")),
            )
            out_jobs.append(res)
        return {"ok": True, "peak_vram_gib": peak_vram_gib(), "jobs": out_jobs}

    resume_path = Path(args.resume_lora) if args.resume_lora and Path(args.resume_lora).is_file() else None
    model = LocalGlimmer30BSleepModel(
        gguf_path, donor_path, rank=args.rank, alpha=float(args.rank), device=device, resume_lora=None
    )
    return _train_single_job_on_loaded_model(
        model=model,
        tok=tok,
        dataset_path=Path(args.dataset),
        out_st=Path(args.out_safetensors),
        epochs=args.epochs,
        grad_accum=args.grad_accum,
        lr=args.lr,
        max_len=args.max_len,
        resume_lora=resume_path,
        tag="global",
    )


def main() -> None:
    p = argparse.ArgumentParser(description="100% Local 24GB GPU 30B GGUF-Direct Catalyzed QLoRA Sleep Trainer")
    p.add_argument("--self-test", action="store_true")
    p.add_argument("--gguf", default=resolve_default_gguf())
    p.add_argument("--donor", default=str(resolve_default_donor()))
    p.add_argument("--tok-dir", default=None)
    p.add_argument("--dataset", default=None)
    p.add_argument("--batch-manifest", default=None, help="JSON list of per-project sleep training jobs (single 30B load)")
    p.add_argument("--resume-lora", default=None)
    p.add_argument("--out-safetensors", default=str(Path.home() / ".jac/sleep/adapters/glimmer15_sleep_local_stateful.safetensors"))
    p.add_argument("--rank", type=int, default=32)
    p.add_argument("--epochs", type=int, default=3)
    p.add_argument("--grad-accum", type=int, default=4)
    p.add_argument("--lr", type=float, default=2.5e-5)
    p.add_argument("--max-len", type=int, default=2048)
    p.add_argument("--seq-len", type=int, default=1024)
    args = p.parse_args()

    if args.self_test:
        if not args.gguf:
            raise SystemExit("Pass --gguf <path-to-Muse-Glimmer-1.5-Q4_K.gguf> for --self-test")
        gguf_p = Path(args.gguf).expanduser()
        tok_src = resolve_tokenizer_source(args.tok_dir, gguf_p)
        run_self_test(gguf_p, Path(args.donor).expanduser(), tok_src, rank=args.rank, seq_len=args.seq_len)
    else:
        if not args.dataset and not args.batch_manifest:
            raise SystemExit("--dataset or --batch-manifest is required when not running --self-test")
        res = run_local_sleep_train(args)
        print(json.dumps(res, indent=2), flush=True)


if __name__ == "__main__":
    main()
