#!/usr/bin/env bash
# Build Linux installers (.deb + .AppImage) locally via Docker on macOS/Linux.
#
# Usage:
#   pnpm tauri:build:linux
#   LINUX_ARCH=arm64 pnpm tauri:build:linux
#   BUNDLES=deb,rpm,appimage pnpm tauri:build:linux
#
# Outputs:
#   dist-linux/SkillDock-v<version>-Linux-<arch>.deb
#   dist-linux/SkillDock-v<version>-Linux-<arch>.AppImage

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ARCH="${LINUX_ARCH:-amd64}"
BUNDLES="${BUNDLES:-deb,appimage}"
OUT_DIR="${ROOT_DIR}/dist-linux"

case "${ARCH}" in
  amd64|x86_64|x64)
    DOCKER_PLATFORM="linux/amd64"
    ARCH_LABEL="x64"
    ;;
  arm64|aarch64)
    DOCKER_PLATFORM="linux/arm64"
    ARCH_LABEL="arm64"
    ;;
  *)
    echo "Unsupported LINUX_ARCH: ${ARCH} (use amd64 or arm64)" >&2
    exit 1
    ;;
esac

if ! command -v docker >/dev/null 2>&1; then
  echo "docker not found. Please install Docker Desktop or Colima first." >&2
  exit 1
fi

if ! docker info >/dev/null 2>&1; then
  echo "Docker daemon is not running. Start Docker Desktop / Colima and retry." >&2
  exit 1
fi

IMAGE_TAG="skill-dock-linux-builder:${ARCH_LABEL}-u22"
CARGO_VOL="skill-dock-linux-cargo-${ARCH_LABEL}"
TARGET_VOL="skill-dock-linux-target-${ARCH_LABEL}"
PNPM_VOL="skill-dock-linux-pnpm-${ARCH_LABEL}"
NODE_MOD_VOL="skill-dock-linux-nodemodules-${ARCH_LABEL}"

if ! docker image inspect "${IMAGE_TAG}" >/dev/null 2>&1 || [[ "${REBUILD_BUILDER:-0}" == "1" ]]; then
  echo "[linux-build] Building cached Ubuntu 22.04 Tauri builder image (${IMAGE_TAG})..."
  docker build --platform "${DOCKER_PLATFORM}" -t "${IMAGE_TAG}" - <<'EOF'
FROM ubuntu:22.04
ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
      wget \
      file \
      git \
      build-essential \
      pkg-config \
      libwebkit2gtk-4.1-dev \
      libxdo-dev \
      libssl-dev \
      libayatana-appindicator3-dev \
      librsvg2-dev \
      patchelf \
      rpm \
      squashfs-tools \
    && rm -rf /var/lib/apt/lists/*

# Node.js 20 + pnpm 10
RUN curl -fsSL https://deb.nodesource.com/setup_20.x | bash - \
    && apt-get install -y --no-install-recommends nodejs \
    && corepack enable \
    && corepack prepare pnpm@10.26.2 --activate \
    && rm -rf /var/lib/apt/lists/*

# Rust stable
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
RUN curl https://sh.rustup.rs -sSf | sh -s -- -y --profile minimal --default-toolchain stable
EOF
fi

mkdir -p "${OUT_DIR}"
VERSION="$(node -p "require('${ROOT_DIR}/package.json').version")"

echo "[linux-build] Building SkillDock v${VERSION} (${DOCKER_PLATFORM}, bundles=${BUNDLES})..."

docker run --rm \
  --platform "${DOCKER_PLATFORM}" \
  -e APPIMAGE_EXTRACT_AND_RUN=1 \
  -e CARGO_TARGET_DIR=/cache/target \
  -e PNPM_STORE_DIR=/cache/pnpm-store \
  -e BUNDLES="${BUNDLES}" \
  -e VERSION="${VERSION}" \
  -e ARCH_LABEL="${ARCH_LABEL}" \
  -v "${ROOT_DIR}:/workspace" \
  -v "${CARGO_VOL}:/usr/local/cargo/registry" \
  -v "${TARGET_VOL}:/cache/target" \
  -v "${PNPM_VOL}:/cache/pnpm-store" \
  -v "${NODE_MOD_VOL}:/workspace/node_modules" \
  -w /workspace \
  "${IMAGE_TAG}" \
  bash -euo pipefail -c '
    pnpm install --frozen-lockfile
    node ./scripts/sync-version.mjs
    pnpm exec tauri build --config src-tauri/tauri.private-ci.conf.json --bundles "${BUNDLES}"

    BUNDLE="/cache/target/release/bundle"
    mkdir -p /workspace/dist-linux
    shopt -s nullglob
    for f in "${BUNDLE}"/deb/*.deb; do
      cp "$f" "/workspace/dist-linux/SkillDock-v${VERSION}-Linux-${ARCH_LABEL}.deb"
    done
    for f in "${BUNDLE}"/appimage/*.AppImage; do
      cp "$f" "/workspace/dist-linux/SkillDock-v${VERSION}-Linux-${ARCH_LABEL}.AppImage"
      chmod +x "/workspace/dist-linux/SkillDock-v${VERSION}-Linux-${ARCH_LABEL}.AppImage"
    done
    for f in "${BUNDLE}"/rpm/*.rpm; do
      cp "$f" "/workspace/dist-linux/SkillDock-v${VERSION}-Linux-${ARCH_LABEL}.rpm"
    done
  '

echo "[linux-build] Done! Artifacts in ${OUT_DIR}:"
ls -lh "${OUT_DIR}"
