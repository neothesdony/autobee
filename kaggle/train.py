"""Fine-tune Laya on the perception gate's own question.

The rows come from `export_perception` in AutoBees, already in time order:
first 70% train, a 10% band dropped so the boundary is not two near-identical
ticks, last 20% holdout. The label is the engine's board screen, so a passing
run means the tape predicts the quorum — not that the market is predictable.

Run on Kaggle (T4). Nothing here touches the money path.
"""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path

DATA = Path("/kaggle/input/autobees-perception/perception-train.jsonl")
OUT = Path("/kaggle/working/laya-autobees-perception")
WORK = Path("/kaggle/working/split")
PUSH_REPO = os.environ.get("PUSH_REPO", "neothesdony/laya-autobees-perception")

TRAIN_FRAC = 0.70
DROPPED_FRAC = 0.10


def load_rows() -> list[dict]:
    rows = [json.loads(line) for line in DATA.read_text().splitlines() if line.strip()]
    if not rows:
        sys.exit(f"no rows in {DATA}")
    return rows


def split(rows: list[dict]) -> tuple[list[dict], list[dict]]:
    train_end = int(len(rows) * TRAIN_FRAC)
    holdout_start = int(len(rows) * (TRAIN_FRAC + DROPPED_FRAC))
    train, holdout = rows[:train_end], rows[holdout_start:]
    if not train or not holdout:
        sys.exit(f"split leaves {len(train)} train / {len(holdout)} holdout")
    return train, holdout


def auc(rows: list[tuple[float, bool]]) -> float:
    positives = [p for p, label in rows if label]
    negatives = [p for p, label in rows if not label]
    if not positives or not negatives:
        return 0.0
    wins = 0.0
    for p in positives:
        for n in negatives:
            wins += 1.0 if p > n else 0.5 if p == n else 0.0
    return wins / (len(positives) * len(negatives))


def main() -> None:
    rows = load_rows()
    train, holdout = split(rows)
    WORK.mkdir(parents=True, exist_ok=True)
    (WORK / "train.jsonl").write_text("".join(json.dumps(r) + "\n" for r in train))
    (WORK / "holdout.jsonl").write_text("".join(json.dumps(r) + "\n" for r in holdout))
    positives = sum(1 for r in train if r["expected"]["gate"] == "opportunity")
    print(f"rows {len(rows)}: train {len(train)} ({positives} positive), holdout {len(holdout)}")

    from laya.train import TrainConfig, finetune

    report = finetune(
        str(WORK / "train.jsonl"),
        "english",
        str(OUT),
        TrainConfig(
            epochs=4,
            loss="soft-ce",
            label_smoothing=0.1,
            # The gate's confirm flips the option order. Training with the
            # parallel layout makes that flip a no-op, so it must stay off
            # until the confirm probes the state alone.
            option_layout="sequential",
        ),
    )
    print("skipped:", report.get("skipped"))
    print("calibration:", json.dumps(report.get("calibration", {}))[:400])

    import laya

    agent = laya.load(str(OUT))
    questions = train[0]["questions"]
    scored: list[tuple[float, bool]] = []
    correct = 0
    for row in holdout:
        answer = agent.predict(row["state"], questions)["answers"]["gate"]
        p = float(answer["probabilities"].get("opportunity", 0.0))
        expected = row["expected"]["gate"] == "opportunity"
        scored.append((p, expected))
        correct += (p >= 0.5) == expected
    accuracy = correct / len(holdout)
    print(f"holdout accuracy {accuracy:.3f}  auc {auc(scored):.3f}  n={len(holdout)}")

    token = os.environ.get("HF_TOKEN") or os.environ.get("HUGGINGFACE_TOKEN")
    if token:
        from huggingface_hub import HfApi

        HfApi(token=token).upload_folder(
            repo_id=PUSH_REPO,
            repo_type="model",
            folder_path=str(OUT),
            commit_message="laya-autobees-perception",
        )
        print(f"pushed {PUSH_REPO}")
    else:
        print("no HF token: checkpoint left in /kaggle/working")


if __name__ == "__main__":
    main()
