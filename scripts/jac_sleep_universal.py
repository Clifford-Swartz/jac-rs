#!/usr/bin/env python3
"""
JAC Universal Local Sleep Engine (`jac_sleep_universal.py`)
===========================================================
Model-agnostic, zero-`bitsandbytes`, 100% local ($0.00/night) Catalyzed QLoRA continual
learning engine supporting BOTH Dense and Sparse MoE transformers across ROCm, CUDA, and MPS:
  - Dense:  Qwen3 (0.6B-32B), Qwen2.5 / Coder, Llama-3.x, Mistral, Gemma-2/3, DeepSeek-R1-Distill, Phi-3/4, GLM-4
  - MoE:    Qwen3-MoE (30B-A3B), Qwen3.5-MoE, Qwen4-35B-A3B, GLM-4-MoE, Mixtral, DeepSeek-MoE
            (automatic MoE router-gate freeze + Shared-Expert / Attention surgical targeting!)

Key capabilities:
  1. Zero-`bitsandbytes` on-the-fly 4-bit block quantization (`UniversalCatalyzedQ4Linear`, `gs=128`
     with Triton fastpath on CUDA/ROCm + pure-PyTorch fallback on MPS/CPU) + reusable BF16 scratch.
  2. Automatic Night-1 `FineWeb-Edu` Catalyst Donor Baker (`--auto-bake-donor`) when no pre-baked
     donor exists for the user's chosen model — cached forever in `~/.jac/sleep/donors/`.
  3. Single-load multi-project batch consolidation (`--batch-manifest`) + CPU-offloaded FP32 AdamW.
  4. Zero-dependency native `.gguf` LoRA exporter (`export_universal_gguf_lora`) with automatic
     GGUF tensor header verification and architecture-aware RoPE unpermutation.
"""

from __future__ import annotations

import argparse
import gc
import json
import math
import os
import re
import sys
import time
from pathlib import Path
from typing import Any

import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F

try:
    import triton
    import triton.language as tl
    HAS_TRITON = True
except Exception:
    triton = None  # type: ignore
    tl = None      # type: ignore
    HAS_TRITON = False

def _bootstrap_gguf_py() -> None:
    try:
        import gguf as _g  # noqa: F401
        return
    except Exception:
        pass
    import shutil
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

# ── Canonical HF Leaf -> llama.cpp GGUF `build_lora_mm` Tensor Map ──────────
# Every entry below is verified on `llama.cpp`'s `build_lora_mm` path (`llama-model.cpp:2328`).
# MoE routers (`mlp.gate` / `ffn_gate_inp`) and 3D routed experts are intentionally excluded
# so Sparse MoE models preserve 100% routing stability during Sleep consolidation.
UNIVERSAL_LEAF_TO_GGUF: dict[str, str] = {
    # Attention projections
    "self_attn.q_proj": "attn_q.weight",
    "attn.q_proj": "attn_q.weight",
    "attention.wq": "attn_q.weight",
    "self_attn.k_proj": "attn_k.weight",
    "attn.k_proj": "attn_k.weight",
    "attention.wk": "attn_k.weight",
    "self_attn.v_proj": "attn_v.weight",
    "attn.v_proj": "attn_v.weight",
    "attention.wv": "attn_v.weight",
    "self_attn.gate_proj": "attn_gate.weight",
    "self_attn.o_proj": "attn_output.weight",
    "attn.o_proj": "attn_output.weight",
    "attention.wo": "attn_output.weight",
    # Hybrid Gated DeltaNet / SSM output projection (Qwen3.5 / Qwen4)
    "linear_attn.out_proj": "ssm_out.weight",
    # Dense SwiGLU / GeGLU MLP projections
    "mlp.gate_proj": "ffn_gate.weight",
    "feed_forward.gate_proj": "ffn_gate.weight",
    "feed_forward.w1": "ffn_gate.weight",
    "mlp.up_proj": "ffn_up.weight",
    "feed_forward.up_proj": "ffn_up.weight",
    "feed_forward.w3": "ffn_up.weight",
    "mlp.down_proj": "ffn_down.weight",
    "feed_forward.down_proj": "ffn_down.weight",
    "feed_forward.w2": "ffn_down.weight",
    # Sparse MoE Shared Expert projections (router-frozen!)
    "mlp.shared_expert.gate_proj": "ffn_gate_shexp.weight",
    "mlp.shared_experts.gate_proj": "ffn_gate_shexp.weight",
    "mlp.shared_expert.up_proj": "ffn_up_shexp.weight",
    "mlp.shared_experts.up_proj": "ffn_up_shexp.weight",
    "mlp.shared_expert.down_proj": "ffn_down_shexp.weight",
    "mlp.shared_experts.down_proj": "ffn_down_shexp.weight",
}

HF_MODEL_TYPE_TO_GGUF_ARCH: dict[str, str] = {
    "llama": "llama",
    "mistral": "llama",
    "ministral": "llama",
    "qwen2": "qwen2",
    "qwen2_moe": "qwen2moe",
    "qwen3": "qwen3",
    "qwen3_moe": "qwen3moe",
    "qwen3_5": "qwen35",
    "qwen3_5_moe": "qwen35moe",
    "qwen4": "qwen4exp",
    "qwen4_moe": "qwen4exp",
    "qwen4_exp": "qwen4exp",
    "gemma2": "gemma2",
    "gemma3": "gemma3",
    "gemma3_text": "gemma3",
    "deepseek_v2": "deepseek2",
    "deepseek_v3": "deepseek2",
    "glm4": "glm4",
    "glm4_moe": "glm4moe",
    "phi3": "phi3",
    "starcoder2": "starcoder2",
    "exaone": "exaone",
    "muse_glimmer": "muse-glimmer",
}

# Architectures whose GGUF converter unpermutes HF `rotate_half` Q/K rows to interleaved NORM RoPE
ROPE_UNPERMUTE_GGUF_ARCHS = {"llama", "muse-glimmer"}

OFFLINE_CATALYST_FALLBACK_TEXTS = [
    (
        "In numerical linear algebra, the singular value decomposition factorizes any real or complex matrix M into U Sigma V*, "
        "providing optimal low-rank approximations under both the spectral and Frobenius norms by the Eckart-Young-Mirsky theorem. "
        "When fine-tuning neural networks, projecting updates onto well-conditioned subspaces preserves previously learned representations "
        "while accommodating new task gradients without catastrophic forgetting."
    ),
    (
        "Embedded microcontroller buses such as SPI, I2C, and CAN-FD rely on deterministic clock synchronization and memory-mapped control registers. "
        "Before asserting a peripheral enable bit across asynchronous clock domains, firmware must poll synchronization busy flags to guarantee "
        "register write completion without metastability or framing glitches. Differential signaling over 120-ohm terminated twisted pairs "
        "provides common-mode noise rejection in high-current motor-control harnesses."
    ),
    (
        "Rigid-body inverse kinematics for articulated legged mechanisms maps desired end-effector trajectories in Cartesian space to joint-space angles "
        "and velocities via the analytical Jacobian J(q). Near kinematic singularities, damped least-squares regularization (J^T J + lambda^2 I)^(-1) J^T "
        "bounds joint velocity commands while maintaining smooth torque feedforward under contact transitions."
    ),
    (
        "Boundary-representation solid modeling represents physical parts through topologically closed shells of trimmed analytic surfaces—planes, cylinders, "
        "cones, spheres, and tori—stitched along manifold edges where every directed half-edge pairs with exactly one opposite mate. Watertight boolean "
        "operations require robust surface-surface intersection curves and consistent outward normal orientation."
    ),
]


def vram_gib() -> float:
    return round(torch.cuda.memory_allocated() / (1024**3), 2) if torch.cuda.is_available() else 0.0


def peak_vram_gib() -> float:
    return round(torch.cuda.max_memory_allocated() / (1024**3), 2) if torch.cuda.is_available() else 0.0


# ── Cross-Platform 4-Bit Block Quantizer + Triton / PyTorch Dequantizer ─────
if HAS_TRITON:
    @triton.jit
    def _dequant_u4_grouped_kernel(
        qs_ptr,   # [n_blocks, HALF_GS] uint8
        d_ptr,    # [n_blocks] fp16
        m_ptr,    # [n_blocks] fp16
        out_ptr,  # [n_blocks, GS] bf16
        n_blocks,
        HALF_GS: tl.constexpr,
    ):
        blk = tl.program_id(0)
        if blk >= n_blocks:
            return
        d = tl.load(d_ptr + blk).to(tl.float32)
        m = tl.load(m_ptr + blk).to(tl.float32)
        offs = tl.arange(0, HALF_GS)
        packed = tl.load(qs_ptr + blk * HALF_GS + offs).to(tl.int32)
        lo = (packed & 15).to(tl.float32) * d - m
        hi = ((packed >> 4) & 15).to(tl.float32) * d - m
        out_base = blk * (HALF_GS * 2) + offs
        tl.store(out_ptr + out_base, lo.to(tl.bfloat16))
        tl.store(out_ptr + out_base + HALF_GS, hi.to(tl.bfloat16))


_UNIV_SCRATCH: torch.Tensor | None = None


def _get_scratch(n_elems: int, device: torch.device, dtype: torch.dtype) -> torch.Tensor:
    global _UNIV_SCRATCH
    if _UNIV_SCRATCH is None or _UNIV_SCRATCH.numel() < n_elems or _UNIV_SCRATCH.device != device or _UNIV_SCRATCH.dtype != dtype:
        _UNIV_SCRATCH = torch.empty(max(n_elems, 16 * 1024 * 1024), dtype=dtype, device=device)
    return _UNIV_SCRATCH[:n_elems]


@torch.no_grad()
def pack_weight_u4(w: torch.Tensor, group_size: int = 128) -> tuple[torch.Tensor, torch.Tensor, torch.Tensor, int]:
    """Quantize `[N, K]` tensor into 4-bit grouped `(qs [n_blk, gs//2], d [n_blk], m [n_blk], gs)`."""
    out_f, in_f = w.shape
    gs = group_size
    while gs > 32 and (in_f % gs != 0):
        gs //= 2
    if in_f % gs != 0:
        raise ValueError(f"in_features={in_f} not divisible by 32")
    n_blocks = out_f * (in_f // gs)
    wg = w.detach().float().reshape(n_blocks, gs)
    vmin = wg.amin(dim=-1, keepdim=True)
    vmax = wg.amax(dim=-1, keepdim=True)
    d_h = ((vmax - vmin) * (1.0 / 15.0)).clamp(min=1e-7).to(torch.float16)
    m_h = (-vmin).to(torch.float16)
    d_f = d_h.float()
    m_f = m_h.float()
    q = torch.round((wg + m_f) / d_f).clamp(0.0, 15.0).to(torch.uint8)
    half = gs // 2
    qs = (q[:, :half] | (q[:, half:] << 4)).contiguous()
    return qs, d_h.squeeze(-1).contiguous(), m_h.squeeze(-1).contiguous(), gs


def dequant_u4(
    qs: torch.Tensor,
    d: torch.Tensor,
    m: torch.Tensor,
    out_features: int,
    in_features: int,
    gs: int,
    out_dtype: torch.dtype = torch.bfloat16,
) -> torch.Tensor:
    n_blocks = qs.shape[0]
    half = gs // 2
    if HAS_TRITON and qs.is_cuda and out_dtype == torch.bfloat16 and half in (16, 32, 64, 128):
        buf = _get_scratch(out_features * in_features, qs.device, out_dtype)
        _dequant_u4_grouped_kernel[(n_blocks,)](qs, d, m, buf, n_blocks, HALF_GS=half, num_warps=2)
        return buf.view(out_features, in_features)
    lo = (qs & 0x0F).to(torch.float32)
    hi = (qs >> 4).to(torch.float32)
    q = torch.cat([lo, hi], dim=-1)
    w = q * d.float().unsqueeze(-1) - m.float().unsqueeze(-1)
    return w.reshape(out_features, in_features).to(out_dtype)


class _UniversalCatalyzedQ4Fn(torch.autograd.Function):
    @staticmethod
    def forward(
        ctx,
        x: torch.Tensor,
        lora_a: torch.Tensor,
        lora_b: torch.Tensor,
        qs: torch.Tensor,
        d: torch.Tensor,
        m: torch.Tensor,
        bias: torch.Tensor | None,
        cat_a: torch.Tensor | None,
        cat_b: torch.Tensor | None,
        cat_scale: float,
        task_scale: float,
        out_features: int,
        in_features: int,
        gs: int,
    ) -> torch.Tensor:
        orig_shape = x.shape
        compute_dtype = lora_a.dtype
        x2d = x.reshape(-1, in_features).to(compute_dtype)
        w = dequant_u4(qs, d, m, out_features, in_features, gs, out_dtype=compute_dtype)
        y = F.linear(x2d, w, bias.to(compute_dtype) if bias is not None else None)

        if cat_a is not None and cat_b is not None and cat_scale != 0.0:
            hc = F.linear(x2d, cat_a.to(compute_dtype))
            y = y + F.linear(hc, cat_b.to(compute_dtype)) * cat_scale

        h_task = F.linear(x2d, lora_a)
        y = y + F.linear(h_task, lora_b) * task_scale

        ctx.save_for_backward(x2d, h_task, lora_a, lora_b, qs, d, m)
        ctx.cat_a = cat_a
        ctx.cat_b = cat_b
        ctx.cat_scale = cat_scale
        ctx.task_scale = task_scale
        ctx.out_features = out_features
        ctx.in_features = in_features
        ctx.gs = gs
        ctx.orig_shape = orig_shape
        ctx.orig_dtype = x.dtype
        return y.to(x.dtype).view(*orig_shape[:-1], out_features)

    @staticmethod
    def backward(ctx, grad_y: torch.Tensor):
        x2d, h_task, lora_a, lora_b, qs, d, m = ctx.saved_tensors
        compute_dtype = lora_a.dtype
        gy2d = grad_y.reshape(-1, ctx.out_features).to(compute_dtype)

        w = dequant_u4(qs, d, m, ctx.out_features, ctx.in_features, ctx.gs, out_dtype=compute_dtype)
        gx = torch.matmul(gy2d, w)

        if ctx.cat_a is not None and ctx.cat_b is not None and ctx.cat_scale != 0.0:
            gc_mid = torch.matmul(gy2d, ctx.cat_b.to(compute_dtype))
            gx = gx + torch.matmul(gc_mid, ctx.cat_a.to(compute_dtype)) * ctx.cat_scale

        gt_mid = torch.matmul(gy2d, lora_b) * ctx.task_scale
        gx = gx + torch.matmul(gt_mid, lora_a)

        grad_b = torch.matmul(gy2d.t(), h_task) * ctx.task_scale
        grad_a = torch.matmul(gt_mid.t(), x2d)

        return (
            gx.to(ctx.orig_dtype).view(ctx.orig_shape),
            grad_a,
            grad_b,
            None, None, None, None, None, None, None, None, None, None, None,
        )


class UniversalCatalyzedLinear(nn.Module):
    """Drop-in 4-bit quantized linear with frozen Catalyst Donor branch + trainable Sleep LoRA branch."""

    def __init__(
        self,
        base_linear: nn.Linear,
        device: torch.device,
        rank: int = 32,
        alpha: float = 32.0,
        compute_dtype: torch.dtype = torch.bfloat16,
    ):
        super().__init__()
        self.out_features = base_linear.out_features
        self.in_features = base_linear.in_features
        self.rank = rank
        self.task_scale = float(alpha) / float(rank)
        self.cat_scale = 1.0
        self.compute_dtype = compute_dtype

        qs, d, m, gs = pack_weight_u4(base_linear.weight.data, group_size=128)
        self.gs = gs
        self.register_buffer("qs", qs.to(device), persistent=False)
        self.register_buffer("d", d.to(device), persistent=False)
        self.register_buffer("m", m.to(device), persistent=False)
        if base_linear.bias is not None:
            self.register_buffer("bias", base_linear.bias.detach().to(device=device, dtype=compute_dtype), persistent=False)
        else:
            self.bias = None

        self.cat_a: torch.Tensor | None = None
        self.cat_b: torch.Tensor | None = None

        a = torch.empty((rank, self.in_features), dtype=compute_dtype, device=device)
        nn.init.kaiming_uniform_(a, a=math.sqrt(5.0))
        b = torch.zeros((self.out_features, rank), dtype=compute_dtype, device=device)
        self.lora_A = nn.Parameter(a)
        self.lora_B = nn.Parameter(b)

    def set_catalyst(self, cat_a: torch.Tensor | None, cat_b: torch.Tensor | None, scale: float = 1.0) -> None:
        if cat_a is None or cat_b is None:
            self.cat_a = None
            self.cat_b = None
            self.cat_scale = 0.0
        else:
            self.cat_a = cat_a.detach().to(device=self.qs.device, dtype=torch.float16)
            self.cat_b = cat_b.detach().to(device=self.qs.device, dtype=torch.float16)
            self.cat_scale = float(scale)

    def reset_task_lora(self) -> None:
        with torch.no_grad():
            self.lora_A.grad = None
            self.lora_B.grad = None
            nn.init.kaiming_uniform_(self.lora_A, a=math.sqrt(5.0))
            self.lora_B.zero_()

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return _UniversalCatalyzedQ4Fn.apply(
            x,
            self.lora_A,
            self.lora_B,
            self.qs,
            self.d,
            self.m,
            self.bias,
            self.cat_a,
            self.cat_b,
            self.cat_scale,
            self.task_scale,
            self.out_features,
            self.in_features,
            self.gs,
        )


class FrozenQ4Linear(nn.Module):
    """Compact 4-bit frozen linear for non-LoRA modules (e.g. routed MoE experts) to save 3.5x VRAM."""

    def __init__(self, base_linear: nn.Linear, device: torch.device, compute_dtype: torch.dtype = torch.bfloat16):
        super().__init__()
        self.out_features = base_linear.out_features
        self.in_features = base_linear.in_features
        self.compute_dtype = compute_dtype
        qs, d, m, gs = pack_weight_u4(base_linear.weight.data, group_size=128)
        self.gs = gs
        self.register_buffer("qs", qs.to(device), persistent=False)
        self.register_buffer("d", d.to(device), persistent=False)
        self.register_buffer("m", m.to(device), persistent=False)
        if base_linear.bias is not None:
            self.register_buffer("bias", base_linear.bias.detach().to(device=device, dtype=compute_dtype), persistent=False)
        else:
            self.bias = None

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        w = dequant_u4(self.qs, self.d, self.m, self.out_features, self.in_features, self.gs, out_dtype=self.compute_dtype)
        return F.linear(x.to(self.compute_dtype), w, self.bias).to(x.dtype)


class FrozenQ4Experts3D(nn.Module):
    """
    4-bit frozen 3D MoE Expert bank for modern `transformers` (`Qwen3MoeExperts`, `Qwen3_5MoeExperts`,
    `Qwen2MoeExperts`, `MixtralExperts`) where routed experts are stored as 3D `nn.Parameter` tensors
    `gate_up_proj [E, 2*I, H]` and `down_proj [E, H, I]`.
    Compresses routed experts 3.6x (and streams hit experts from CPU RAM if total 4-bit size exceeds
    available GPU VRAM budget), preserving exact autograd wrt `hidden_states` while routers stay frozen.
    """

    def __init__(
        self,
        experts_mod: nn.Module,
        exec_device: torch.device,
        storage_device: torch.device,
        compute_dtype: torch.dtype = torch.bfloat16,
    ):
        super().__init__()
        gu = experts_mod.gate_up_proj.data  # [E, 2*I, H]
        dn = experts_mod.down_proj.data     # [E, H, I]
        self.num_experts = int(gu.shape[0])
        self.gu_out = int(gu.shape[1])
        self.gu_in = int(gu.shape[2])
        self.dn_out = int(dn.shape[1])
        self.dn_in = int(dn.shape[2])
        self.act_fn = experts_mod.act_fn
        self.exec_device = exec_device
        self.compute_dtype = compute_dtype

        gu_qs, gu_d, gu_m, self.gu_gs = pack_weight_u4(gu.reshape(self.num_experts * self.gu_out, self.gu_in), group_size=128)
        dn_qs, dn_d, dn_m, self.dn_gs = pack_weight_u4(dn.reshape(self.num_experts * self.dn_out, self.dn_in), group_size=128)

        self.register_buffer("gu_qs", gu_qs.reshape(self.num_experts, -1, self.gu_gs // 2).to(storage_device), persistent=False)
        self.register_buffer("gu_d", gu_d.reshape(self.num_experts, -1).to(storage_device), persistent=False)
        self.register_buffer("gu_m", gu_m.reshape(self.num_experts, -1).to(storage_device), persistent=False)
        self.register_buffer("dn_qs", dn_qs.reshape(self.num_experts, -1, self.dn_gs // 2).to(storage_device), persistent=False)
        self.register_buffer("dn_d", dn_d.reshape(self.num_experts, -1).to(storage_device), persistent=False)
        self.register_buffer("dn_m", dn_m.reshape(self.num_experts, -1).to(storage_device), persistent=False)

    def forward(
        self,
        hidden_states: torch.Tensor,
        top_k_index: torch.Tensor,
        top_k_weights: torch.Tensor,
    ) -> torch.Tensor:
        dev = hidden_states.device
        final_hidden_states = torch.zeros_like(hidden_states)
        with torch.no_grad():
            expert_mask = F.one_hot(top_k_index, num_classes=self.num_experts + 1).permute(2, 1, 0)
            expert_hit = torch.greater(expert_mask.sum(dim=(-1, -2)), 0).nonzero()

        for hit in expert_hit:
            e_idx = int(hit[0].item())
            if e_idx >= self.num_experts:
                continue
            top_k_pos, token_idx = torch.where(expert_mask[e_idx])
            cur = hidden_states[token_idx].to(self.compute_dtype)

            w_gu = dequant_u4(
                self.gu_qs[e_idx].to(dev, non_blocking=True),
                self.gu_d[e_idx].to(dev, non_blocking=True),
                self.gu_m[e_idx].to(dev, non_blocking=True),
                self.gu_out,
                self.gu_in,
                self.gu_gs,
                out_dtype=self.compute_dtype,
            ).clone()
            gate, up = F.linear(cur, w_gu).chunk(2, dim=-1)
            mid = self.act_fn(gate) * up

            w_dn = dequant_u4(
                self.dn_qs[e_idx].to(dev, non_blocking=True),
                self.dn_d[e_idx].to(dev, non_blocking=True),
                self.dn_m[e_idx].to(dev, non_blocking=True),
                self.dn_out,
                self.dn_in,
                self.dn_gs,
                out_dtype=self.compute_dtype,
            )
            out_e = F.linear(mid, w_dn)
            out_e = out_e * top_k_weights[token_idx, top_k_pos, None].to(self.compute_dtype)
            final_hidden_states.index_add_(0, token_idx, out_e.to(final_hidden_states.dtype))

        return final_hidden_states


class CpuOffloadAdamW:
    def __init__(self, params: list[nn.Parameter], lr: float = 2.5e-5, weight_decay: float = 0.01):
        self.params = params
        self.lr = lr
        self.wd = weight_decay
        self.step_num = 0
        self.master = [p.detach().float().cpu() for p in params]
        self.m1 = [torch.zeros_like(m) for m in self.master]
        self.m2 = [torch.zeros_like(m) for m in self.master]

    def zero_grad(self) -> None:
        for p in self.params:
            p.grad = None

    @torch.no_grad()
    def step(self, lr: float | None = None, max_grad_norm: float = 1.0) -> float:
        self.step_num += 1
        cur_lr = self.lr if lr is None else lr
        norm_sq = sum(float(p.grad.float().pow(2).sum().item()) for p in self.params if p.grad is not None)
        gnorm = math.sqrt(max(norm_sq, 0.0))
        if not math.isfinite(gnorm) or gnorm == 0.0:
            self.zero_grad()
            return gnorm
        clip = min(1.0, max_grad_norm / (gnorm + 1e-6))
        bc1 = 1.0 - (0.9 ** self.step_num)
        bc2 = 1.0 - (0.95 ** self.step_num)
        step_sz = cur_lr / bc1
        inv_bc2 = 1.0 / math.sqrt(bc2)

        for p, master, m1, m2 in zip(self.params, self.master, self.m1, self.m2):
            if p.grad is None:
                continue
            g = p.grad.detach().float().cpu()
            if clip < 1.0:
                g.mul_(clip)
            if self.wd > 0.0:
                master.mul_(1.0 - cur_lr * self.wd)
            m1.mul_(0.9).add_(g, alpha=0.1)
            m2.mul_(0.95).addcmul_(g, g, value=0.05)
            master.addcdiv_(m1, m2.sqrt().mul_(inv_bc2).add_(1e-8), value=-step_sz)
            p.copy_(master.to(device=p.device, dtype=p.dtype))
            p.grad = None
        return gnorm


# ── Universal Module Discovery + GGUF Header Inspection ─────────────────────
def inspect_target_gguf(gguf_path: Path | None) -> dict[str, Any]:
    if gguf_path is None or not gguf_path.is_file():
        return {}
    r = gguf.GGUFReader(str(gguf_path))
    arch = ""
    f_arch = r.fields.get("general.architecture")
    if f_arch:
        arch = bytes(f_arch.parts[f_arch.data[0]]).decode("utf-8", "ignore")

    def _int_kv(key: str) -> int | None:
        f = r.fields.get(key)
        if not f:
            return None
        arr = f.parts[f.data[0]]
        return int(arr[0]) if len(arr) >= 1 else None

    def _str_kv(key: str) -> str:
        f = r.fields.get(key)
        if not f:
            return ""
        return bytes(f.parts[f.data[0]]).decode("utf-8", "ignore")

    n_heads = _int_kv(f"{arch}.attention.head_count")
    n_kv_heads = _int_kv(f"{arch}.attention.head_count_kv") or n_heads
    repo_url = _str_kv("general.base_model.0.repo_url")
    base_name = _str_kv("general.base_model.0.name") or _str_kv("general.name")
    hf_id = ""
    if "huggingface.co/" in repo_url:
        hf_id = repo_url.split("huggingface.co/", 1)[1].strip("/")

    # Map tensor_name -> (in_features=ne0, out_features=ne1), scanning all shards if split (`*-00001-of-0000N.gguf`)
    shard_paths = [gguf_path]
    m_split = re.match(r"^(.+)-\d{5}-of-(\d{5})\.gguf$", gguf_path.name)
    if m_split:
        prefix, total_s = m_split.group(1), int(m_split.group(2))
        shard_paths = [
            p for i in range(1, total_s + 1)
            if (p := gguf_path.parent / f"{prefix}-{i:05d}-of-{total_s:05d}.gguf").is_file()
        ] or [gguf_path]

    tensors: dict[str, tuple[int, int]] = {}
    for idx, sp in enumerate(shard_paths):
        sr = r if idx == 0 and sp == gguf_path else gguf.GGUFReader(str(sp))
        for t in sr.tensors:
            if len(t.shape) == 2:
                tensors[t.name] = (int(t.shape[0]), int(t.shape[1]))
    return {
        "arch": arch,
        "n_heads": n_heads,
        "n_kv_heads": n_kv_heads,
        "hf_id": hf_id,
        "base_name": base_name,
        "tensors": tensors,
    }


_LAYER_RE = re.compile(r"(?:^|\.)(?:layers|h|blocks)\.(\d+)\.(.+)$")


def map_hf_module_to_gguf(mod_name: str) -> tuple[int, str, str] | None:
    """
    Map an HF module path (e.g. `model.layers.3.self_attn.q_proj` or
    `model.language_model.layers.0.mlp.shared_expert.gate_proj`)
    to `(layer_idx, leaf_key, "blk.{i}.{suffix}")`.
    Explicitly skips vision towers, MTP heads, embeddings, and MoE routers/3D experts!
    """
    low = mod_name.lower()
    if any(skip in low for skip in ("vision", "visual", "mm_projector", "mtp.", "nextn", "audio")):
        return None
    m = _LAYER_RE.search(mod_name)
    if not m:
        return None
    layer_idx = int(m.group(1))
    leaf = m.group(2)
    # Never touch individual routed experts (`experts.0.gate_proj`) or MoE routers (`mlp.gate`)
    if "experts." in leaf and not leaf.startswith(("mlp.shared_expert.", "mlp.shared_experts.")):
        return None
    gguf_suf = UNIVERSAL_LEAF_TO_GGUF.get(leaf)
    if gguf_suf is None:
        return None
    return layer_idx, leaf, f"blk.{layer_idx}.{gguf_suf}"


def attach_universal_q4_and_lora(
    model: nn.Module,
    device: torch.device,
    rank: int,
    gguf_meta: dict[str, Any],
    compute_dtype: torch.dtype = torch.bfloat16,
) -> list[tuple[str, str, str, UniversalCatalyzedLinear]]:
    """
    Walk `model`, freeze all parameters, quantize target `build_lora_mm` linears into
    `UniversalCatalyzedLinear` (verified against `gguf_meta["tensors"]` when present!),
    and quantize heavy non-target linears (like routed MoE experts) into `FrozenQ4Linear`.
    Returns list of `(canonical_key, leaf, gguf_tensor_name, module)`.
    """
    for p in model.parameters():
        p.requires_grad_(False)

    gguf_tensors: dict[str, tuple[int, int]] = gguf_meta.get("tensors", {})
    replacements: list[tuple[nn.Module, str, nn.Module]] = []
    cpu_pinned_experts: list[FrozenQ4Experts3D] = []
    attached: list[tuple[str, str, str, UniversalCatalyzedLinear]] = []

    # Estimate total 4-bit routed-expert footprint so 30B-35B MoEs can stream experts from CPU if GPU VRAM is tight
    total_3d_expert_elems = 0
    for _, mod in model.named_modules():
        gu = getattr(mod, "gate_up_proj", None)
        dn = getattr(mod, "down_proj", None)
        if isinstance(gu, nn.Parameter) and isinstance(dn, nn.Parameter) and gu.ndim == 3 and dn.ndim == 3:
            total_3d_expert_elems += gu.numel() + dn.numel()
    est_expert_4bit_bytes = int(total_3d_expert_elems * 0.54)
    total_vram_bytes = torch.cuda.get_device_properties(device).total_memory if (device.type == "cuda" and torch.cuda.is_available()) else 0
    expert_storage_dev = (
        torch.device("cpu")
        if (device.type == "cuda" and total_vram_bytes > 0 and est_expert_4bit_bytes > int(total_vram_bytes * 0.62))
        else device
    )

    for full_name, mod in list(model.named_modules()):
        gu = getattr(mod, "gate_up_proj", None)
        dn = getattr(mod, "down_proj", None)
        if (
            isinstance(gu, nn.Parameter)
            and isinstance(dn, nn.Parameter)
            and gu.ndim == 3
            and dn.ndim == 3
            and hasattr(mod, "act_fn")
            and gu.shape[2] % 32 == 0
            and dn.shape[2] % 32 == 0
        ):
            parent_path, _, attr = full_name.rpartition(".")
            parent = model.get_submodule(parent_path) if parent_path else model
            q4_exp = FrozenQ4Experts3D(mod, exec_device=device, storage_device=expert_storage_dev, compute_dtype=compute_dtype)
            replacements.append((parent, attr, q4_exp))
            if expert_storage_dev.type == "cpu":
                cpu_pinned_experts.append(q4_exp)
            continue

        if not isinstance(mod, nn.Linear):
            continue
        if full_name.endswith("lm_head") or "embed" in full_name.lower():
            continue

        parent_path, _, attr = full_name.rpartition(".")
        parent = model.get_submodule(parent_path) if parent_path else model
        mapped = map_hf_module_to_gguf(full_name)

        if mapped is not None and mod.in_features % 32 == 0:
            layer_idx, leaf, gguf_tname = mapped
            shape_ok = True
            if gguf_tensors:
                if gguf_tname not in gguf_tensors:
                    shape_ok = False
                else:
                    ne0, ne1 = gguf_tensors[gguf_tname]
                    if (ne0, ne1) != (mod.in_features, mod.out_features):
                        shape_ok = False
            if shape_ok:
                cat_lin = UniversalCatalyzedLinear(mod, device=device, rank=rank, alpha=float(rank), compute_dtype=compute_dtype)
                canon_key = f"layers.{layer_idx}.{leaf}"
                replacements.append((parent, attr, cat_lin))
                attached.append((canon_key, leaf, gguf_tname, cat_lin))
                continue

        # Compress large frozen non-target linears (e.g. routed MoE experts) to 4-bit; leave tiny MoE routers untouched in BF16/FP32!
        is_router = mod.out_features <= 512 and any(k in full_name.lower() for k in ("gate", "router"))
        if (not is_router) and mod.in_features % 32 == 0 and (mod.in_features * mod.out_features >= 512 * 512):
            replacements.append((parent, attr, FrozenQ4Linear(mod, device=device, compute_dtype=compute_dtype)))
        else:
            mod.to(device=device, dtype=compute_dtype)

    for parent, attr, new_mod in replacements:
        setattr(parent, attr, new_mod)

    # Move remaining small modules (norms, embeddings, lm_head, routers) to device, keeping CPU-streamed 3D expert banks on CPU
    model.to(device=device)
    for q4_exp in cpu_pinned_experts:
        q4_exp.to(device=torch.device("cpu"))
    gc.collect()
    if torch.cuda.is_available():
        torch.cuda.empty_cache()
    return attached


def chunked_causal_ce_loss(model: nn.Module, input_ids: torch.Tensor, labels: torch.Tensor, chunk_size: int = 256) -> torch.Tensor:
    """
    Compute exact causal cross-entropy without materializing a massive `[1, T, V]` FP32 logits tensor!
    Calls the inner backbone (`model.model` / `model.language_model`) directly when available.
    """
    backbone = getattr(model, "model", None) or getattr(model, "language_model", None) or getattr(model, "transformer", None)
    lm_head = getattr(model, "lm_head", None) or getattr(model, "output", None)
    if backbone is not None and lm_head is not None and isinstance(lm_head, nn.Linear):
        out = backbone(input_ids=input_ids, use_cache=False)
        hidden = out[0] if isinstance(out, (tuple, list)) else out.last_hidden_state
        h = hidden.squeeze(0)[:-1]  # [T-1, H]
        tgt = labels[1:]            # [T-1]
        n_valid = (tgt >= 0).sum().clamp(min=1)
        losses = []
        for s in range(0, h.shape[0], chunk_size):
            e = min(h.shape[0], s + chunk_size)
            lbl_c = tgt[s:e]
            if not (lbl_c >= 0).any():
                continue
            logits_c = lm_head(h[s:e]).float()
            losses.append(F.cross_entropy(logits_c, lbl_c, ignore_index=-100, reduction="sum"))
        if not losses:
            return h.sum() * 0.0
        return torch.stack(losses).sum() / n_valid.float()

    # Generic fallback via standard model forward
    out = model(input_ids=input_ids, labels=input_ids, use_cache=False)
    logits = out.logits.squeeze(0)[:-1].float()
    return F.cross_entropy(logits, labels[1:], ignore_index=-100)


# ── Automatic Night-1 Catalyst Donor Baker ──────────────────────────────────
def stream_catalyst_token_chunks(tok: Any, n_chunks: int = 120, seq_len: int = 1024) -> list[torch.Tensor]:
    """Stream `FineWeb-Edu` (`streaming=True`, ~5 MB download) with offline engineering fallback."""
    buf: list[int] = []
    chunks: list[torch.Tensor] = []
    try:
        from datasets import load_dataset
        ds = load_dataset("HuggingFaceFW/fineweb-edu", name="sample-10BT", split="train", streaming=True)
        for row in ds:
            txt = str(row.get("text", "")).strip()
            if len(txt) < 120:
                continue
            buf.extend(tok.encode(txt, add_special_tokens=False))
            while len(buf) >= seq_len:
                chunks.append(torch.tensor([buf[:seq_len]], dtype=torch.long))
                buf = buf[seq_len:]
                if len(chunks) >= n_chunks:
                    return chunks
    except Exception as e:
        print(f"[catalyst-baker] FineWeb-Edu stream unavailable ({e}); using embedded offline corpus.", flush=True)

    idx = 0
    while len(chunks) < n_chunks:
        txt = OFFLINE_CATALYST_FALLBACK_TEXTS[idx % len(OFFLINE_CATALYST_FALLBACK_TEXTS)]
        idx += 1
        buf.extend(tok.encode(txt, add_special_tokens=False))
        while len(buf) >= min(seq_len, 256) and len(chunks) < n_chunks:
            take = min(seq_len, len(buf))
            chunks.append(torch.tensor([buf[:take]], dtype=torch.long))
            buf = buf[take:]
    return chunks


def bake_catalyst_donor_in_place(
    model: nn.Module,
    attached: list[tuple[str, str, str, UniversalCatalyzedLinear]],
    tok: Any,
    donor_out: Path,
    device: torch.device,
    steps: int = 120,
    seq_len: int = 1024,
    lr: float = 4e-5,
) -> dict[str, Any]:
    print(f"[catalyst-baker] Baking one-time FineWeb-Edu Catalyst Donor ({steps} steps, seq={seq_len}) -> {donor_out.name}", flush=True)
    t0 = time.time()
    for _, _, _, lin in attached:
        lin.set_catalyst(None, None, 0.0)
        lin.reset_task_lora()

    chunks = stream_catalyst_token_chunks(tok, n_chunks=max(steps, 16), seq_len=seq_len)
    params = [p for _, _, _, lin in attached for p in (lin.lora_A, lin.lora_B)]
    opt = CpuOffloadAdamW(params, lr=lr, weight_decay=0.0)

    last_loss = 0.0
    for step in range(steps):
        ids = chunks[step % len(chunks)].to(device)
        lbl = ids.squeeze(0).clone()
        loss = chunked_causal_ce_loss(model, ids, lbl)
        loss.backward()
        last_loss = float(loss.item())
        opt.step(lr=lr)
        if (step + 1) % max(1, steps // 4) == 0 or step == 0:
            print(f"  [donor {step+1}/{steps}] loss={last_loss:.4f} VRAM={vram_gib():.2f} GiB", flush=True)

    tensors: dict[str, torch.Tensor] = {}
    frob_sq = 0.0
    with torch.no_grad():
        for canon_key, _, gguf_tname, lin in attached:
            af = lin.lora_A.detach().to(torch.float16).cpu().contiguous()
            bf = lin.lora_B.detach().to(torch.float16).cpu().contiguous()
            sc = float(lin.task_scale)
            tensors[f"{canon_key}.lora_A"] = af
            tensors[f"{canon_key}.lora_B"] = bf
            tensors[f"{canon_key}.scale"] = torch.tensor([sc], dtype=torch.float32)
            # Fold baked catalyst into frozen branch & reset task LoRA!
            lin.set_catalyst(af, bf, sc)
            lin.reset_task_lora()
            btb = bf.float().t() @ bf.float()
            aat = af.float() @ af.float().t()
            frob_sq += float((btb * aat).sum().item()) * (sc * sc)

    donor_out.parent.mkdir(parents=True, exist_ok=True)
    tmp = donor_out.with_suffix(".safetensors.tmp")
    save_file(tensors, str(tmp))
    tmp.replace(donor_out)
    del opt
    gc.collect()
    dt = round(time.time() - t0, 2)
    frob = round(math.sqrt(max(frob_sq, 0.0)), 4)
    print(f"[catalyst-baker] Saved {donor_out.name} (||Δ_cat||_F={frob}, {dt}s) — cached forever!", flush=True)
    return {"donor_path": str(donor_out), "steps": steps, "final_loss": round(last_loss, 4), "frob_norm": frob, "elapsed_s": dt}


def load_catalyst_donor_into_attached(
    attached: list[tuple[str, str, str, UniversalCatalyzedLinear]],
    donor_path: Path,
) -> int:
    loaded = 0
    with safe_open(str(donor_path), framework="pt", device="cpu") as f:
        keys = set(f.keys())
        for canon_key, _, _, lin in attached:
            ak = f"{canon_key}.lora_A"
            bk = f"{canon_key}.lora_B"
            sk = f"{canon_key}.scale"
            if ak in keys and bk in keys:
                ca = f.get_tensor(ak)
                cb = f.get_tensor(bk)
                sc = float(f.get_tensor(sk).item()) if sk in keys else 1.0
                if ca.shape[1] == lin.in_features and cb.shape[0] == lin.out_features:
                    lin.set_catalyst(ca, cb, sc)
                    loaded += 1
    return loaded


# ── Universal Zero-Dependency Native `.gguf` LoRA Exporter ──────────────────
def unpermute_for_rope_np(arr: np.ndarray, n_heads: int) -> np.ndarray:
    dim1, dim2 = arr.shape
    return arr.reshape(n_heads, 2, dim1 // n_heads // 2, dim2).transpose(0, 2, 1, 3).reshape(dim1, dim2).copy()


def export_universal_gguf_lora(
    attached: list[tuple[str, str, str, UniversalCatalyzedLinear]],
    out_gguf: Path,
    arch: str,
    n_heads: int | None,
    n_kv_heads: int | None,
    dtype: str = "f16",
    out_safetensors: Path | None = None,
) -> dict[str, Any]:
    t0 = time.time()
    np_dtype = np.float16 if dtype == "f16" else np.float32
    ggml_type = gguf.GGMLQuantizationType.F16 if dtype == "f16" else gguf.GGMLQuantizationType.F32

    rank = attached[0][3].rank
    alpha = float(attached[0][3].task_scale * rank)
    need_rope_unperm = arch in ROPE_UNPERMUTE_GGUF_ARCHS

    out_gguf.parent.mkdir(parents=True, exist_ok=True)
    tmp_gguf = out_gguf.with_suffix(".gguf.tmp")
    writer = gguf.GGUFWriter(str(tmp_gguf), arch)
    writer.add_type(gguf.GGUFType.ADAPTER)
    writer.add_string(gguf.Keys.Adapter.TYPE, "lora")
    writer.add_float32(gguf.Keys.Adapter.LORA_ALPHA, alpha)
    writer.add_string("general.name", out_gguf.stem)

    st_dict: dict[str, torch.Tensor] = {}
    frob_sq = 0.0
    n_pairs = 0

    with torch.no_grad():
        for canon_key, leaf, gguf_tname, lin in attached:
            af = lin.lora_A.detach().float().cpu()
            bf = lin.lora_B.detach().float().cpu()
            sc = float(lin.task_scale)
            if out_safetensors is not None:
                st_dict[f"{canon_key}.lora_A"] = af.contiguous()
                st_dict[f"{canon_key}.lora_B"] = bf.contiguous()
                st_dict[f"{canon_key}.scale"] = torch.tensor([sc], dtype=torch.float32)

            a_np = af.numpy()
            b_np = bf.numpy()
            if need_rope_unperm:
                if leaf.endswith("q_proj") or leaf.endswith("wq"):
                    if n_heads and b_np.shape[0] % (n_heads * 2) == 0:
                        b_np = unpermute_for_rope_np(b_np, n_heads)
                elif leaf.endswith("k_proj") or leaf.endswith("wk"):
                    kh = n_kv_heads or n_heads
                    if kh and b_np.shape[0] % (kh * 2) == 0:
                        b_np = unpermute_for_rope_np(b_np, kh)

            btb = b_np.T @ b_np
            aat = a_np @ a_np.T
            frob_sq += float(np.sum(btb * aat)) * (sc * sc)

            writer.add_tensor(f"{gguf_tname}.lora_a", a_np.astype(np_dtype, copy=False), raw_dtype=ggml_type)
            writer.add_tensor(f"{gguf_tname}.lora_b", b_np.astype(np_dtype, copy=False), raw_dtype=ggml_type)
            n_pairs += 1

    writer.write_header_to_file()
    writer.write_kv_data_to_file()
    writer.write_tensors_to_file()
    writer.close()
    tmp_gguf.replace(out_gguf)

    if out_safetensors is not None:
        out_safetensors.parent.mkdir(parents=True, exist_ok=True)
        tmp_st = out_safetensors.with_suffix(".safetensors.tmp")
        save_file(st_dict, str(tmp_st))
        tmp_st.replace(out_safetensors)

    return {
        "ok": True,
        "arch": arch,
        "rank": rank,
        "alpha": alpha,
        "tensor_pairs": n_pairs,
        "rope_unpermuted": need_rope_unperm,
        "frob_norm": round(math.sqrt(max(frob_sq, 0.0)), 4),
        "size_mb": round(out_gguf.stat().st_size / (1024 * 1024), 1),
        "gguf": str(out_gguf),
        "elapsed_s": round(time.time() - t0, 2),
    }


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
        if getattr(tok, "chat_template", None):
            pref_str = tok.apply_chat_template([{"role": "user", "content": u_txt}], tokenize=False, add_generation_prompt=True)
        else:
            pref_str = f"User: {u_txt}\nAssistant: "
        full_str = pref_str + a_txt + (tok.eos_token or "")

    full_ids = tok.encode(full_str, add_special_tokens=False)
    pref_ids = tok.encode(pref_str, add_special_tokens=False)
    if len(full_ids) > max_len:
        full_ids = full_ids[:max_len]
    if len(full_ids) < 12 or len(pref_ids) >= len(full_ids) - 2:
        return None
    ids_t = torch.tensor([full_ids], dtype=torch.long)
    lbl_t = torch.tensor(full_ids, dtype=torch.long)
    lbl_t[: len(pref_ids)] = -100
    return ids_t, lbl_t


def resolve_gguf_arch_and_heads(model: nn.Module, gguf_meta: dict[str, Any]) -> tuple[str, int | None, int | None]:
    if gguf_meta.get("arch"):
        return gguf_meta["arch"], gguf_meta.get("n_heads"), gguf_meta.get("n_kv_heads")
    cfg = getattr(model, "config", None)
    tcfg = getattr(cfg, "text_config", cfg)
    mtype = str(getattr(tcfg, "model_type", None) or getattr(cfg, "model_type", "llama")).lower()
    arch = HF_MODEL_TYPE_TO_GGUF_ARCH.get(mtype, mtype)
    nh = getattr(tcfg, "num_attention_heads", None)
    nkv = getattr(tcfg, "num_key_value_heads", nh)
    return arch, nh, nkv


def train_single_project(
    model: nn.Module,
    attached: list[tuple[str, str, str, UniversalCatalyzedLinear]],
    tok: Any,
    dataset_path: Path,
    out_gguf: Path,
    out_st: Path | None,
    arch: str,
    n_heads: int | None,
    n_kv_heads: int | None,
    device: torch.device,
    epochs: int = 3,
    grad_accum: int = 4,
    lr: float = 2.5e-5,
    max_len: int = 2048,
    tag: str = "project",
) -> dict[str, Any]:
    rows = [json.loads(l) for l in dataset_path.read_text(encoding="utf-8").splitlines() if l.strip()]
    samples = [s for r in rows if (s := tokenize_trace_row(tok, r, max_len=max_len)) is not None]
    if not samples:
        raise RuntimeError(f"[{tag}] No valid supervised samples in {dataset_path}")

    for _, _, _, lin in attached:
        lin.reset_task_lora()

    params = [p for _, _, _, lin in attached for p in (lin.lora_A, lin.lora_B)]
    opt = CpuOffloadAdamW(params, lr=lr, weight_decay=0.01)

    total_micro = len(samples) * epochs
    ga = max(1, min(grad_accum, len(samples)))
    total_steps = max(1, math.ceil(total_micro / ga))
    warmup = max(1, int(0.1 * total_steps))

    t0 = time.time()
    micro = 0
    step_n = 0
    last_loss = 0.0
    rng = np.random.default_rng(42)

    for ep in range(epochs):
        for idx in rng.permutation(len(samples)).tolist():
            ids_cpu, lbl_cpu = samples[idx]
            loss = chunked_causal_ce_loss(model, ids_cpu.to(device), lbl_cpu.to(device)) / float(ga)
            loss.backward()
            last_loss = float(loss.item()) * float(ga)
            micro += 1
            if micro % ga == 0 or micro == total_micro:
                step_n += 1
                if step_n <= warmup:
                    cur_lr = lr * (step_n / float(warmup))
                else:
                    prog = (step_n - warmup) / max(1.0, float(total_steps - warmup))
                    cur_lr = lr * 0.5 * (1.0 + math.cos(math.pi * min(1.0, prog)))
                gnorm = opt.step(lr=cur_lr)
                print(
                    f"[{tag} ep {ep+1}/{epochs} step {step_n}/{total_steps}] "
                    f"loss={last_loss:.4f} gnorm={gnorm:.3f} VRAM={vram_gib():.2f}/peak={peak_vram_gib():.2f} GiB",
                    flush=True,
                )

    exp = export_universal_gguf_lora(attached, out_gguf, arch, n_heads, n_kv_heads, dtype="f16", out_safetensors=out_st)
    del opt
    gc.collect()
    return {
        "ok": True,
        "project": tag,
        "samples": len(samples),
        "epochs": epochs,
        "opt_steps": step_n,
        "final_loss": round(last_loss, 4),
        "peak_vram_gib": peak_vram_gib(),
        "elapsed_s": round(time.time() - t0, 2),
        **exp,
    }


def main() -> None:
    p = argparse.ArgumentParser(description="JAC Universal Local Catalyzed QLoRA Sleep Engine (Dense + MoE)")
    p.add_argument("--hf-model", default=None, help="HuggingFace repo ID or local directory")
    p.add_argument("--target-gguf", default=None, help="Target .gguf file for exact arch/tensor matching")
    p.add_argument("--donor", required=True, help="Catalyst donor .safetensors path (auto-baked if missing)")
    p.add_argument("--auto-bake-donor", action="store_true", default=True)
    p.add_argument("--donor-steps", type=int, default=100)
    p.add_argument("--donor-seq-len", type=int, default=1024)
    p.add_argument("--dataset", default=None)
    p.add_argument("--out-gguf", default=None)
    p.add_argument("--out-safetensors", default=None)
    p.add_argument("--batch-manifest", default=None)
    p.add_argument("--rank", type=int, default=32)
    p.add_argument("--epochs", type=int, default=3)
    p.add_argument("--grad-accum", type=int, default=4)
    p.add_argument("--lr", type=float, default=2.5e-5)
    p.add_argument("--max-len", type=int, default=2048)
    args = p.parse_args()

    from transformers import AutoModelForCausalLM, AutoTokenizer

    gguf_path = Path(args.target_gguf).expanduser() if args.target_gguf else None
    gguf_meta = inspect_target_gguf(gguf_path)
    hf_id = args.hf_model or gguf_meta.get("hf_id")
    if not hf_id:
        raise SystemExit("Could not infer --hf-model from GGUF metadata; pass --hf-model <repo_or_dir> (or set sleep.hfBaseModel in ~/.jac/config.json).")

    device = torch.device("cuda" if torch.cuda.is_available() else ("mps" if torch.backends.mps.is_available() else "cpu"))
    compute_dtype = torch.bfloat16 if (device.type == "cuda" and torch.cuda.is_bf16_supported()) else torch.float16
    if torch.cuda.is_available():
        torch.cuda.reset_peak_memory_stats()

    print(f"[universal-sleep] Loading {hf_id} -> 4-bit Catalyzed QLoRA on {device} ({compute_dtype})…", flush=True)
    tok = AutoTokenizer.from_pretrained(hf_id, trust_remote_code=True)
    # Load on CPU in BF16/FP16 first so large 14B-35B models never OOM GPU before 4-bit packing
    raw_model = AutoModelForCausalLM.from_pretrained(
        hf_id,
        torch_dtype=compute_dtype,
        low_cpu_mem_usage=True,
        trust_remote_code=True,
    )
    if hasattr(raw_model, "gradient_checkpointing_enable"):
        try:
            raw_model.gradient_checkpointing_enable(gradient_checkpointing_kwargs={"use_reentrant": False})
        except Exception:
            raw_model.gradient_checkpointing_enable()
    raw_model.train()

    attached = attach_universal_q4_and_lora(raw_model, device=device, rank=args.rank, gguf_meta=gguf_meta, compute_dtype=compute_dtype)
    if not attached:
        raise RuntimeError(f"No compatible LoRA linear targets matched for {hf_id}")
    arch, n_heads, n_kv_heads = resolve_gguf_arch_and_heads(raw_model, gguf_meta)
    print(
        f"[universal-sleep] Attached {len(attached)} LoRA matrices (arch={arch}, r={args.rank}, router_frozen=True) | VRAM={vram_gib():.2f} GiB",
        flush=True,
    )

    donor_path = Path(args.donor).expanduser()
    donor_info: dict[str, Any] | None = None
    if donor_path.is_file():
        n_loaded = load_catalyst_donor_into_attached(attached, donor_path)
        print(f"[universal-sleep] Loaded cached Catalyst Donor ({n_loaded}/{len(attached)} matrices) from {donor_path.name}", flush=True)
        if n_loaded == 0 and args.auto_bake_donor:
            donor_info = bake_catalyst_donor_in_place(
                raw_model, attached, tok, donor_path, device, steps=args.donor_steps, seq_len=args.donor_seq_len
            )
    elif args.auto_bake_donor:
        donor_info = bake_catalyst_donor_in_place(
            raw_model, attached, tok, donor_path, device, steps=args.donor_steps, seq_len=args.donor_seq_len
        )

    if args.batch_manifest:
        jobs = json.loads(Path(args.batch_manifest).read_text(encoding="utf-8"))
        results = []
        for job in jobs:
            res = train_single_project(
                model=raw_model,
                attached=attached,
                tok=tok,
                dataset_path=Path(job["dataset"]),
                out_gguf=Path(job["out_gguf"]),
                out_st=Path(job["out_safetensors"]) if job.get("out_safetensors") else None,
                arch=arch,
                n_heads=n_heads,
                n_kv_heads=n_kv_heads,
                device=device,
                epochs=int(job.get("epochs", args.epochs)),
                grad_accum=int(job.get("grad_accum", args.grad_accum)),
                lr=float(job.get("lr", args.lr)),
                max_len=int(job.get("max_len", args.max_len)),
                tag=str(job.get("slug", "project")),
            )
            results.append(res)
        print(json.dumps({"ok": True, "arch": arch, "donor_baked": donor_info, "peak_vram_gib": peak_vram_gib(), "jobs": results}, indent=2), flush=True)
    else:
        if not args.dataset or not args.out_gguf:
            raise SystemExit("--dataset and --out-gguf (or --batch-manifest) required")
        res = train_single_project(
            model=raw_model,
            attached=attached,
            tok=tok,
            dataset_path=Path(args.dataset),
            out_gguf=Path(args.out_gguf),
            out_st=Path(args.out_safetensors) if args.out_safetensors else None,
            arch=arch,
            n_heads=n_heads,
            n_kv_heads=n_kv_heads,
            device=device,
            epochs=args.epochs,
            grad_accum=args.grad_accum,
            lr=args.lr,
            max_len=args.max_len,
            tag="single",
        )
        res["donor_baked"] = donor_info
        print(json.dumps(res, indent=2), flush=True)


if __name__ == "__main__":
    main()
