#!/usr/bin/env python3
"""
GPU PyTorch trainer for Checkers NNUE: (4x128 -> 256)x2 + 1 -> 8 (SCReLU).
Exports quantized i16/i32 binary weights matching src/nnue.rs bit-for-bit.

Usage:
  python3 tools/train_nnue.py data/gen1.bin --out nets/gen1.bin --epochs 20 --lam 0.75
  python3 tools/train_nnue.py data/gen1.bin data/gen2.bin --out nets/gen2.bin --epochs 20 --lam 0.60
"""

import argparse
import os
import struct
import time
import numpy as np
import torch
import torch.nn as nn

HIDDEN = 256
INPUT_SIZE = 512
OUTPUT_BUCKETS = 8
QA = 255.0
QB = 64.0
SCALE = 400.0
SYS_EVEN_32 = 0x0F0F0F0F

SAMPLE_DTYPE = np.dtype([
    ("black", "<u4"),
    ("white", "<u4"),
    ("kings", "<u4"),
    ("score", "<i2"),
    ("stm", "u1"),
    ("wdl", "u1"),
])


class CheckersNNUE(nn.Module):
    def __init__(self) -> None:
        super().__init__()
        self.ft = nn.Linear(INPUT_SIZE, HIDDEN)
        # Feature factorization: a shared 128-feature layer folded into all four
        # king-presence buckets on export (zero runtime cost; rare buckets share
        # statistical strength with the common ones instead of overfitting).
        self.ft_shared = nn.Linear(128, HIDDEN, bias=False)
        self.out_w = nn.Parameter(torch.zeros(OUTPUT_BUCKETS, HIDDEN * 2))
        self.out_b = nn.Parameter(torch.zeros(OUTPUT_BUCKETS))
        self.out_opp = nn.Parameter(torch.zeros(OUTPUT_BUCKETS))
        # Residual bucket initialization: per-bucket deltas start at zero so all
        # four king buckets begin identically from the shared base; the shared
        # layer carries the initial random features.
        nn.init.zeros_(self.ft.weight)
        nn.init.zeros_(self.ft.bias)
        nn.init.kaiming_uniform_(self.ft_shared.weight, a=0.0, nonlinearity="relu")
        # Tiny output noise so ft receives non-zero gradients from the first batch
        # (out_w itself still starts near zero for a sane initial scale).
        nn.init.uniform_(self.out_w, -0.01, 0.01)

    def forward(self, x_stm, x_opp, plane_stm, plane_opp, bucket, opp_sign):
        h_stm = torch.clamp(self.ft(x_stm) + self.ft_shared(plane_stm), 0.0, 1.0).square()
        h_opp = torch.clamp(self.ft(x_opp) + self.ft_shared(plane_opp), 0.0, 1.0).square()
        h = torch.cat([h_stm, h_opp], dim=1)
        w = self.out_w[bucket]
        raw = (h * w).sum(dim=1) + self.out_b[bucket] + self.out_opp[bucket] * opp_sign
        return raw * SCALE

    def clamp_weights(self) -> None:
        with torch.no_grad():
            self.ft.weight.clamp_(-1.98, 1.98)
            self.ft.bias.clamp_(-1.98, 1.98)
            self.ft_shared.weight.clamp_(-1.98, 1.98)
            self.out_w.clamp_(-1.98, 1.98)


def decode_batch_gpu(black, white, kings, stm, shifts, even_mask):
    """Vectorized GPU bitboard -> (x_stm[B,512], x_opp[B,512], bucket[B], opp_sign[B])."""
    B = black.shape[0]
    dev = black.device

    b_men = black & ~kings
    b_kng = black & kings
    w_men = white & ~kings
    w_kng = white & kings

    bm = ((b_men[:, None] >> shifts) & 1).float()
    bk = ((b_kng[:, None] >> shifts) & 1).float()
    wm = ((w_men[:, None] >> shifts) & 1).float()
    wk = ((w_kng[:, None] >> shifts) & 1).float()

    # Exact 180-degree rotation (sq -> 31 - sq)
    bm_r = torch.flip(bm, dims=[1])
    bk_r = torch.flip(bk, dims=[1])
    wm_r = torch.flip(wm, dims=[1])
    wk_r = torch.flip(wk, dims=[1])

    # Base 128-feature planes per perspective
    plane_b = torch.cat([bm, bk, wm, wk], dim=1)          # [B, 128]
    plane_w = torch.cat([wm_r, wk_r, bm_r, bk_r], dim=1)  # [B, 128]

    has_bk = (b_kng != 0).long()
    has_wk = (w_kng != 0).long()
    kb_b = (has_bk << 1) | has_wk
    kb_w = (has_wk << 1) | has_bk

    is_white = (stm == 1)
    plane_stm = torch.where(is_white[:, None], plane_w, plane_b)
    plane_opp = torch.where(is_white[:, None], plane_b, plane_w)
    kb_stm = torch.where(is_white, kb_w, kb_b)
    kb_opp = torch.where(is_white, kb_b, kb_w)

    # Scatter 128-wide plane into active king-presence bucket of [B, 512]
    x_stm = torch.zeros((B, INPUT_SIZE), dtype=torch.float32, device=dev)
    x_opp = torch.zeros((B, INPUT_SIZE), dtype=torch.float32, device=dev)
    ar = torch.arange(128, device=dev)[None, :]
    x_stm.scatter_(1, kb_stm[:, None] * 128 + ar, plane_stm)
    x_opp.scatter_(1, kb_opp[:, None] * 128 + ar, plane_opp)

    b_cnt = (bm + bk).sum(dim=1)
    w_cnt = (wm + wk).sum(dim=1)
    total = (b_cnt + w_cnt).long().clamp(min=1)
    bucket = ((total - 1) // 3).clamp(0, OUTPUT_BUCKETS - 1)

    occ = bm + bk + wm + wk
    even_cnt = (occ * even_mask[None, :]).sum(dim=1).long()
    has_move = (even_cnt & 1) == 1
    opp_active = (b_cnt == w_cnt) & (total <= 16)
    opp_sign = torch.where(
        opp_active,
        torch.where(has_move, torch.ones_like(b_cnt), -torch.ones_like(b_cnt)),
        torch.zeros_like(b_cnt),
    )
    return x_stm, x_opp, plane_stm, plane_opp, bucket, opp_sign


def export_nnue(model: CheckersNNUE, out_path: str) -> None:
    os.makedirs(os.path.dirname(out_path) or ".", exist_ok=True)
    # Fold the shared factorization layer into every king-presence bucket slice.
    ft_w_float = model.ft.weight.detach().cpu().numpy().copy()  # [256, 512]
    shared_w = model.ft_shared.weight.detach().cpu().numpy()   # [256, 128]
    for b in range(4):
        ft_w_float[:, b * 128:(b + 1) * 128] += shared_w
    ft_w = np.round(ft_w_float.T * QA).clip(-32767, 32767).astype("<i2")
    ft_b = np.round(model.ft.bias.detach().cpu().numpy() * QA).clip(-32767, 32767).astype("<i2")
    out_w = np.round(model.out_w.detach().cpu().numpy() * QB).clip(-127, 127).astype("<i2")
    out_b = np.round(model.out_b.detach().cpu().numpy() * (QA * QB)).astype("<i4")
    out_opp = np.round(model.out_opp.detach().cpu().numpy() * (QA * QB)).astype("<i4")

    with open(out_path, "wb") as f:
        f.write(b"CKNNUE01")
        f.write(struct.pack("<II", 1, HIDDEN))
        f.write(ft_w.tobytes())
        f.write(ft_b.tobytes())
        f.write(out_w.tobytes())
        f.write(out_b.tobytes())
        f.write(out_opp.tobytes())
    print(f"Exported quantized NNUE -> {out_path} ({os.path.getsize(out_path):,} bytes)")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("data", nargs="+", help="One or more .bin datagen files")
    ap.add_argument("--out", default="nets/nnue.bin", help="Output quantized binary path")
    ap.add_argument("--epochs", type=int, default=20)
    ap.add_argument("--batch-size", type=int, default=16384)
    ap.add_argument("--lr", type=float, default=1.5e-3)
    ap.add_argument("--lam", type=float, default=0.75, help="Blend: lam*eval + (1-lam)*wdl")
    ap.add_argument("--wdl-k", type=float, default=None, help="Sigmoid cp scale K (default: auto-fit on validation set)")
    ap.add_argument("--resume", default=None, help="Optional .pt checkpoint to fine-tune")
    args = ap.parse_args()

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    if device.type == "cpu":
        torch.set_num_threads(max(1, os.cpu_count() or 8))
    print(f"Training on {device} | threads={torch.get_num_threads()} | lam={args.lam}, K={args.wdl_k}, epochs={args.epochs}")

    arrays = [np.fromfile(p, dtype=SAMPLE_DTYPE) for p in args.data]
    raw = np.concatenate(arrays)
    n_total = len(raw)
    print(f"Loaded {n_total:,} positions from {len(args.data)} file(s)")

    rng = np.random.default_rng(42)
    # Contiguous tail split: data is game-sequential, so whole games land in
    # validation (no adjacent-position leakage across the split). With
    # multiple files concatenated, validation = the newest teacher's tail
    # games (e.g. gen2.bin when training on gen1.bin + gen2.bin).
    n_val = min(max(n_total // 20, 10_000), 250_000)
    val_idx = np.arange(n_total - n_val, n_total)
    tr_idx = np.arange(0, n_total - n_val)

    # Keep compact tensors on CPU RAM (16 bytes/pos) and stream batches to GPU
    black_all = torch.from_numpy(raw["black"].astype(np.int64))
    white_all = torch.from_numpy(raw["white"].astype(np.int64))
    kings_all = torch.from_numpy(raw["kings"].astype(np.int64))
    score_all = torch.from_numpy(raw["score"].astype(np.float32))
    stm_all = torch.from_numpy(raw["stm"].astype(np.int64))
    wdl_all = torch.from_numpy(raw["wdl"].astype(np.float32) * 0.5)

    if args.wdl_k is None:
        # Fit the sigmoid centipawn scale K on the validation split: the K whose
        # sigmoid(score/K) best matches the actual WDL outcomes in MSE.
        vs = score_all[val_idx].numpy().astype(np.float64)
        vw = wdl_all[val_idx].numpy().astype(np.float64)
        best_k, best_mse = 160.0, float("inf")
        for k in np.arange(20.0, 401.0, 5.0):
            pred = 1.0 / (1.0 + np.exp(-vs / k))
            mse = float(np.mean((pred - vw) ** 2))
            if mse < best_mse:
                best_k, best_mse = float(k), mse
        args.wdl_k = best_k
        print(f"Auto-fit wdl_k={best_k:.0f} (val MSE={best_mse:.6f})")

    shifts = torch.arange(32, dtype=torch.int64, device=device)[None, :]
    even_mask = torch.tensor([(SYS_EVEN_32 >> i) & 1 for i in range(32)], dtype=torch.float32, device=device)

    model = CheckersNNUE().to(device)
    if args.resume:
        model.load_state_dict(torch.load(args.resume, map_location=device))
        print(f"Resumed weights from {args.resume}")

    # No weight decay: clamp_weights() regularizes, and decay would shrink rare
    # sparse bucket features that only fire in a few percent of positions.
    opt = torch.optim.AdamW(model.parameters(), lr=args.lr, weight_decay=0.0)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=args.epochs, eta_min=1e-5)

    best_val = float("inf")
    bs = args.batch_size
    t0 = time.time()

    for ep in range(1, args.epochs + 1):
        model.train()
        order = torch.from_numpy(rng.permutation(tr_idx))
        tr_loss_sum = 0.0
        tr_batches = 0

        for start in range(0, len(order), bs):
            idx = order[start : start + bs]
            b = black_all[idx].to(device, non_blocking=True)
            w = white_all[idx].to(device, non_blocking=True)
            k = kings_all[idx].to(device, non_blocking=True)
            s = stm_all[idx].to(device, non_blocking=True)
            sc = score_all[idx].to(device, non_blocking=True)
            wdl = wdl_all[idx].to(device, non_blocking=True)

            x_stm, x_opp, plane_stm, plane_opp, bucket, opp_sign = decode_batch_gpu(b, w, k, s, shifts, even_mask)
            pred_cp = model(x_stm, x_opp, plane_stm, plane_opp, bucket, opp_sign)
            pred_wdl = torch.sigmoid(pred_cp / args.wdl_k)
            target = args.lam * torch.sigmoid(sc / args.wdl_k) + (1.0 - args.lam) * wdl

            loss = (pred_wdl - target).abs().pow(2.5).mean()
            opt.zero_grad(set_to_none=True)
            loss.backward()
            opt.step()
            model.clamp_weights()

            tr_loss_sum += loss.item()
            tr_batches += 1

        sched.step()

        model.eval()
        val_loss_sum = 0.0
        val_batches = 0
        val_t = torch.from_numpy(val_idx)
        with torch.no_grad():
            for start in range(0, len(val_t), bs):
                idx = val_t[start : start + bs]
                b = black_all[idx].to(device, non_blocking=True)
                w = white_all[idx].to(device, non_blocking=True)
                k = kings_all[idx].to(device, non_blocking=True)
                s = stm_all[idx].to(device, non_blocking=True)
                sc = score_all[idx].to(device, non_blocking=True)
                wdl = wdl_all[idx].to(device, non_blocking=True)

                x_stm, x_opp, plane_stm, plane_opp, bucket, opp_sign = decode_batch_gpu(b, w, k, s, shifts, even_mask)
                pred_cp = model(x_stm, x_opp, plane_stm, plane_opp, bucket, opp_sign)
                pred_wdl = torch.sigmoid(pred_cp / args.wdl_k)
                target = args.lam * torch.sigmoid(sc / args.wdl_k) + (1.0 - args.lam) * wdl
                val_loss_sum += (pred_wdl - target).abs().pow(2.5).mean().item()
                val_batches += 1

        tr_loss = tr_loss_sum / max(tr_batches, 1)
        val_loss = val_loss_sum / max(val_batches, 1)
        print(
            f"Epoch {ep:2d}/{args.epochs} | lr={sched.get_last_lr()[0]:.2e} | "
            f"train={tr_loss:.6f} | val={val_loss:.6f} | elapsed={time.time()-t0:.1f}s"
        )
        if val_loss < best_val:
            best_val = val_loss
            export_nnue(model, args.out)
            torch.save(model.state_dict(), args.out + ".pt")


if __name__ == "__main__":
    main()
