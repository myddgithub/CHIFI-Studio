#!/usr/bin/env python3
"""Download and unpack the SOFA source tree or the Mandarin singing model."""

from __future__ import annotations

import argparse
import shutil
import ssl
import sys
import urllib.request
import zipfile
from pathlib import Path


def log(message: str) -> None:
    print(message, flush=True)


def download(url: str, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    log(f"download {url}")

    def report(block: int, block_size: int, total: int) -> None:
        if total <= 0:
            return
        done = min(block * block_size, total)
        log(f"{done * 100 // total}% {done}/{total}")

    context = ssl.create_default_context()
    try:
        import certifi

        context = ssl.create_default_context(cafile=certifi.where())
    except Exception:
        pass
    try:
        with urllib.request.urlopen(url, context=context) as response, dest.open("wb") as out:
            total = int(response.headers.get("Content-Length") or 0)
            done = 0
            while True:
                chunk = response.read(1024 * 256)
                if not chunk:
                    break
                out.write(chunk)
                done += len(chunk)
                report(done, 1, total)
    except Exception as exc:
        log(f"download failed ({exc}); trying curl")
        curl = shutil.which("curl") or shutil.which("curl.exe")
        if not curl:
            raise
        import subprocess

        completed = subprocess.run([curl, "-L", "--fail", "-o", str(dest), url])
        if completed.returncode != 0:
            raise SystemExit(f"curl download failed: {completed.returncode}") from exc
    log(f"saved {dest} ({dest.stat().st_size} bytes)")


def extract(zip_path: Path, dest: Path) -> None:
    dest.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(zip_path) as archive:
        archive.extractall(dest)


def install_source(url: str, sofa_dir: Path, work: Path) -> None:
    if (sofa_dir / "infer.py").is_file() and (sofa_dir / "dictionary" / "opencpop-extension.txt").is_file():
        log(f"SOFA source already present: {sofa_dir}")
        return
    zip_path = work / "sofa-src.zip"
    unpack = work / "sofa-src"
    if unpack.exists():
        shutil.rmtree(unpack)
    download(url, zip_path)
    extract(zip_path, unpack)
    roots = [path for path in unpack.iterdir() if path.is_dir()]
    source = roots[0] if len(roots) == 1 else unpack
    if sofa_dir.exists():
        shutil.rmtree(sofa_dir)
    shutil.move(str(source), str(sofa_dir))
    if not (sofa_dir / "infer.py").is_file():
        raise SystemExit(f"SOFA archive did not contain infer.py: {sofa_dir}")
    log(f"installed SOFA source to {sofa_dir}")


def find_ckpt(root: Path) -> Path | None:
    matches = sorted(root.rglob("*.ckpt"))
    return matches[0] if matches else None


def find_mandarin_ckpt(sofa_dir: Path) -> Path | None:
    roots = [sofa_dir / "ckpt", sofa_dir]
    for root in roots:
        if not root.is_dir():
            continue
        for path in sorted(root.rglob("*.ckpt")):
            if "tgm_en" not in str(path).lower():
                return path
    return None


def english_ckpt(sofa_dir: Path) -> Path:
    return sofa_dir / "ckpt" / "tgm_en_v100" / "model.ckpt"


def english_dictionary(sofa_dir: Path) -> Path:
    return sofa_dir / "dictionary" / "english.txt"


def install_model(url: str, sofa_dir: Path, work: Path) -> None:
    existing = find_mandarin_ckpt(sofa_dir)
    if existing is not None:
        log(f"SOFA model already present: {existing}")
        return
    zip_path = work / "sofa-model.zip"
    unpack = work / "sofa-model"
    if unpack.exists():
        shutil.rmtree(unpack)
    download(url, zip_path)
    extract(zip_path, unpack)
    ckpt = find_ckpt(unpack)
    if ckpt is None:
        raise SystemExit("model archive did not contain a .ckpt file")
    target_dir = sofa_dir / "ckpt" / ckpt.parent.name
    target_dir.mkdir(parents=True, exist_ok=True)
    target = target_dir / ckpt.name
    shutil.copy2(ckpt, target)
    log(f"installed SOFA model to {target}")


def install_english(url: str, sofa_dir: Path, work: Path) -> None:
    target = english_ckpt(sofa_dir)
    dictionary = english_dictionary(sofa_dir)
    if target.is_file() and dictionary.is_file():
        log(f"English SOFA model already present: {target}")
        return
    zip_path = work / "sofa-english.zip"
    unpack = work / "sofa-english"
    if unpack.exists():
        shutil.rmtree(unpack)
    download(url, zip_path)
    extract(zip_path, unpack)
    ckpt = find_ckpt(unpack)
    if ckpt is None:
        raise SystemExit("English model archive did not contain a .ckpt file")
    dicts = sorted(unpack.rglob("dict.txt"))
    if not dicts:
        raise SystemExit("English model archive did not contain dict.txt")
    target.parent.mkdir(parents=True, exist_ok=True)
    dictionary.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(ckpt, target)
    shutil.copy2(dicts[0], dictionary)
    log(f"installed English SOFA model to {target}")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--kind", choices=("source", "model", "english"), required=True)
    parser.add_argument("--url", required=True)
    parser.add_argument("--sofa-dir", required=True)
    parser.add_argument("--work-dir", required=True)
    args = parser.parse_args()
    sofa_dir = Path(args.sofa_dir)
    work = Path(args.work_dir)
    work.mkdir(parents=True, exist_ok=True)
    if args.kind == "source":
        install_source(args.url, sofa_dir, work)
    elif args.kind == "english":
        install_english(args.url, sofa_dir, work)
    else:
        install_model(args.url, sofa_dir, work)


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        print(exc, file=sys.stderr, flush=True)
        raise
