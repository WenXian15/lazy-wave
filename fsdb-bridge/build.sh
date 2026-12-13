#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

VERDI_ROOT="${VERDI_HOME:-${NOVAS_HOME:-${FSDB_READER_HOME:-}}}"
if [[ -z "${VERDI_ROOT}" ]]; then
  echo "ERROR: Set VERDI_HOME or NOVAS_HOME to your Synopsys Verdi installation." >&2
  echo "Example: VERDI_HOME=/opt/synopsys/verdi ./fsdb-bridge/build.sh" >&2
  exit 1
fi

INC_DIR="${VERDI_ROOT}/share/FsdbReader"
if [[ ! -f "${INC_DIR}/ffrAPI.h" ]]; then
  echo "ERROR: Could not find ffrAPI.h in ${INC_DIR}" >&2
  exit 1
fi

LIB_DIR=""
for cand in \
  "${VERDI_ROOT}/share/FsdbReader/LINUX64" \
  "${VERDI_ROOT}/share/FsdbReader/linux64" \
  "${VERDI_ROOT}/share/PLI/VCS/LINUX64" \
  "${VERDI_ROOT}/share/PLI/VCS/linux64"; do
  if [[ -f "${cand}/libnffr.so" ]] || [[ -f "${cand}/libnffr.a" ]]; then
    LIB_DIR="${cand}"
    break
  fi
done

if [[ -z "${LIB_DIR}" ]]; then
  echo "ERROR: Could not find libnffr.(so|a) under ${VERDI_ROOT}/share/FsdbReader/" >&2
  exit 1
fi

OUT_BIN="${SCRIPT_DIR}/lazy-wave-fsdb-bridge"
echo "Building ${OUT_BIN}"
echo "  INC_DIR: ${INC_DIR}"
echo "  LIB_DIR: ${LIB_DIR}"

g++ -O2 -std=c++17 \
  -I"${INC_DIR}" \
  "${SCRIPT_DIR}/lazy_wave_fsdb_bridge.cpp" \
  -L"${LIB_DIR}" \
  -Wl,-rpath,"${LIB_DIR}" \
  -lnffr -lnsys -lz -ldl -lpthread \
  -o "${OUT_BIN}"

if [[ -f "${ROOT_DIR}/lazy-wave" ]]; then
  cp "${OUT_BIN}" "${ROOT_DIR}/lazy-wave-fsdb-bridge"
  echo "Copied bridge next to ${ROOT_DIR}/lazy-wave"
fi
if [[ -d "${ROOT_DIR}/target/release" ]]; then
  cp "${OUT_BIN}" "${ROOT_DIR}/target/release/lazy-wave-fsdb-bridge"
  echo "Copied bridge next to target/release/lazy-wave"
fi

echo "Done! Run lazy-wave on any .fsdb file:"
echo "  ./target/release/lazy-wave sim.fsdb --fsdb-bridge ${OUT_BIN}"
