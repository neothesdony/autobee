#!/bin/bash
# Run vegaml calibration on Kaggle
# Prerequisites: kaggle CLI authenticated (kaggle config set -n user -v YOUR_USERNAME)

set -e

KAGGLE_USER="neothesdony"
DATASET="neothesdony/autobees-perception"
KERNEL="neothesdony/autobees-vegaml-fit"

echo "=== Pushing vegaml fit kernel to Kaggle ==="
cd /home/thesdony/AutoBees/kaggle

# Push kernel
kaggle kernels push -p .

echo "=== Running kernel on Kaggle (GPU T4) ==="
kaggle kernels run $KERNEL --gpu

echo "=== Waiting for completion ==="
kaggle kernels output $KERNEL --wait

echo "=== Downloading output ==="
kaggle kernels output $KERNEL -p /tmp/vegaml-fit-output

echo "=== Extracting calibration ==="
mkdir -p /home/thesdony/AutoBees/data/vegaml-fit
unzip -o /tmp/vegaml-fit-output/autobees-vegaml-fit.zip -d /home/thesdony/AutoBees/data/vegaml-fit/

echo "=== Verifying calibration ==="
ls -la /home/thesdony/AutoBees/data/vegaml-fit/

echo "=== Done! Deploy with: docker compose up -d --build ==="