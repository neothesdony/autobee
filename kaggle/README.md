# Kaggle training for Laya × AutoBees

The perception gate is a two-way judgement: "is there a tradable opportunity
right now, or is there no edge?". This directory fine-tunes
`convaiinnovations/laya` to answer exactly that, over exactly the state the
gate reads — no other question, no other encoding.

## The dataset is the exporter's output

```bash
cargo run --jobs 2 --bin export_perception            # data/perception-train.jsonl
```

`export_perception` refuses (exit 2) below 100 positives, because a fine-tune
below that cannot be held out. Its rows are written in time order, so the
kernel's split — first 70% train, 10% dropped as an autocorrelation band, last
20% holdout — is a time split without needing a timestamp in the row.

**The label is the screen, not a fill.** `board_screen` is the quorum verdict
the engine itself computes from the cycle's memos; the gate exists to predict
it from the tape without paying for the workers. A fill within two hours is the
old, sparse label (`--label fills`), kept only for comparison.

## Run it

1. Upload the JSONL as a private dataset (`dataset-metadata.json`):

   ```bash
   mkdir -p /tmp/opencode/autobees-perception
   cp data/perception-train.jsonl /tmp/opencode/autobees-perception/
   cp kaggle/dataset-metadata.json /tmp/opencode/autobees-perception/dataset-metadata.json
   kaggle datasets create -p /tmp/opencode/autobees-perception
   ```

2. Push the kernel (`kernel-metadata.json`):

   ```bash
   mkdir -p /tmp/opencode/autobees-kernel
   cp kaggle/train.py kaggle/kernel-metadata.json /tmp/opencode/autobees-kernel/
   kaggle kernels push -p /tmp/opencode/autobees-kernel --accelerator NvidiaTeslaT4
   kaggle kernels status neothesdony/autobees-perception-train
   kaggle kernels logs neothesdony/autobees-perception-train
   ```

3. Serve the result as a separate checkpoint, never by overwriting
   `laya-beebots-futures`:

   ```
   AGENT_PERCEPTION_MODEL=neothesdony/laya-autobees-perception
   ```

## What a passing run means

Held-out accuracy and AUC over the screen's verdict. If AUC is near 0.5, the
tape does not contain the screen's answer — stop training and change the gate's
inputs or remove it. If it is high, the gate is a cheap surrogate for the
quorum and worth serving at a fitted threshold, not at the hand-set 0.7.

Nothing in this directory gates money; the run only produces a checkpoint.
