#!/usr/bin/env python3
"""Download, check and unpack the SOFA source tree or one of its models.

Everything fetched here ends up being executed: the source is Python code and
a `.ckpt` model is a pickle, which runs code when it is loaded. So nothing is
installed until it matches the SHA-256 the player was built with:

* a model archive is checked as a file, before it is opened;
* the source archive is checked by its contents after unpacking into a
  scratch folder, because GitHub builds those zip files on request and does
  not promise the same bytes every time. The contents of a commit are fixed.
"""

from __future__ import annotations

import argparse
import hashlib
import shutil
import ssl
import sys
import urllib.request
import zipfile
from pathlib import Path


def log(message: str) -> None:
    print(message, flush=True)


def download_with_curl(url: str, dest: Path) -> None:
    curl = shutil.which("curl") or shutil.which("curl.exe")
    if not curl:
        raise SystemExit("curl is not available")
    import subprocess

    completed = subprocess.run(
        [curl, "-L", "--fail", "--retry", "3", "-o", str(dest), url]
    )
    if completed.returncode != 0:
        raise SystemExit(f"curl download failed: {completed.returncode}")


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
        # urllib can finish without an error after a truncated body. A short
        # file would then fail the later digest check and stop the install.
        if total > 0 and dest.stat().st_size != total:
            raise RuntimeError(
                f"truncated download: got {dest.stat().st_size} of {total} bytes"
            )
    except Exception as exc:
        log(f"download failed ({exc}); trying curl")
        dest.unlink(missing_ok=True)
        download_with_curl(url, dest)
    log(f"saved {dest} ({dest.stat().st_size} bytes)")


def file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while True:
            chunk = handle.read(1024 * 1024)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def tree_sha256(root: Path) -> str:
    """SHA-256 of a folder's contents: every file's relative path, size and
    bytes, in sorted path order. It does not depend on how the files were
    packed or on their dates."""
    digest = hashlib.sha256()
    files = sorted(
        (path.relative_to(root).as_posix(), path) for path in root.rglob("*") if path.is_file()
    )
    for name, path in files:
        digest.update(name.encode("utf-8"))
        digest.update(b"\0")
        digest.update(str(path.stat().st_size).encode("ascii"))
        digest.update(b"\0")
        with path.open("rb") as handle:
            while True:
                chunk = handle.read(1024 * 1024)
                if not chunk:
                    break
                digest.update(chunk)
    return digest.hexdigest()


def require_digest(what: str, actual: str, expected: str) -> None:
    if actual.lower() != expected.lower():
        raise SystemExit(
            f"{what} does not match the expected SHA-256; nothing was installed.\n"
            f"  expected {expected.lower()}\n"
            f"  got      {actual.lower()}\n"
            "The download may be incomplete or the file on the server has changed."
        )
    log(f"{what} verified (sha256 {actual[:16]}...)")


def extract(zip_path: Path, dest: Path) -> None:
    """Unpack, refusing any entry that would land outside `dest`."""
    dest.mkdir(parents=True, exist_ok=True)
    base = dest.resolve()
    with zipfile.ZipFile(zip_path) as archive:
        for member in archive.infolist():
            target = (base / member.filename).resolve()
            if target != base and base not in target.parents:
                raise SystemExit(f"archive entry escapes the target folder: {member.filename}")
        archive.extractall(dest)


def fetch_archive(url: str, zip_path: Path, sha256: str | None) -> None:
    """Download `url`. With `sha256`, the file must match before it is used;
    a leftover file that already matches is reused instead of downloaded."""
    if sha256 and zip_path.is_file() and file_sha256(zip_path).lower() == sha256.lower():
        log(f"using verified download {zip_path}")
        return
    download(url, zip_path)
    if sha256:
        try:
            require_digest(zip_path.name, file_sha256(zip_path), sha256)
        except SystemExit:
            log("digest mismatch; retrying download with curl")
            zip_path.unlink(missing_ok=True)
            download_with_curl(url, zip_path)
            try:
                require_digest(zip_path.name, file_sha256(zip_path), sha256)
            except SystemExit:
                zip_path.unlink(missing_ok=True)
                raise


def install_source(url: str, sofa_dir: Path, work: Path, sha256: str) -> None:
    if (sofa_dir / "infer.py").is_file() and (sofa_dir / "dictionary" / "opencpop-extension.txt").is_file():
        log(f"SOFA source already present: {sofa_dir}")
        return
    zip_path = work / "sofa-src.zip"
    unpack = work / "sofa-src"
    if unpack.exists():
        shutil.rmtree(unpack)
    download(url, zip_path)
    try:
        extract(zip_path, unpack)
        roots = [path for path in unpack.iterdir() if path.is_dir()]
        source = roots[0] if len(roots) == 1 else unpack
        require_digest("SOFA source", tree_sha256(source), sha256)
    except (SystemExit, zipfile.BadZipFile, OSError) as exc:
        log(f"source unpack failed ({exc}); retrying download with curl")
        shutil.rmtree(unpack, ignore_errors=True)
        zip_path.unlink(missing_ok=True)
        download_with_curl(url, zip_path)
        extract(zip_path, unpack)
        roots = [path for path in unpack.iterdir() if path.is_dir()]
        source = roots[0] if len(roots) == 1 else unpack
        try:
            require_digest("SOFA source", tree_sha256(source), sha256)
        except SystemExit:
            shutil.rmtree(unpack, ignore_errors=True)
            zip_path.unlink(missing_ok=True)
            raise
    if not (source / "infer.py").is_file():
        raise SystemExit("SOFA archive did not contain infer.py")
    if sofa_dir.exists():
        # Copy over what is there instead of deleting it first: the folder may
        # already hold 800 MB of models and the English dictionary.
        shutil.copytree(source, sofa_dir, dirs_exist_ok=True)
    else:
        shutil.move(str(source), str(sofa_dir))
    shutil.rmtree(unpack, ignore_errors=True)
    zip_path.unlink(missing_ok=True)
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


def install_model(url: str, sofa_dir: Path, work: Path, sha256: str) -> None:
    existing = find_mandarin_ckpt(sofa_dir)
    if existing is not None:
        log(f"SOFA model already present: {existing}")
        return
    zip_path = work / "sofa-model.zip"
    unpack = work / "sofa-model"
    if unpack.exists():
        shutil.rmtree(unpack)
    fetch_archive(url, zip_path, sha256)
    extract(zip_path, unpack)
    ckpt = find_ckpt(unpack)
    if ckpt is None:
        raise SystemExit("model archive did not contain a .ckpt file")
    target_dir = sofa_dir / "ckpt" / ckpt.parent.name
    target_dir.mkdir(parents=True, exist_ok=True)
    target = target_dir / ckpt.name
    shutil.copy2(ckpt, target)
    shutil.rmtree(unpack, ignore_errors=True)
    zip_path.unlink(missing_ok=True)
    log(f"installed SOFA model to {target}")


def install_english(url: str, sofa_dir: Path, work: Path, sha256: str) -> None:
    target = english_ckpt(sofa_dir)
    dictionary = english_dictionary(sofa_dir)
    if target.is_file() and dictionary.is_file():
        log(f"English SOFA model already present: {target}")
        return
    zip_path = work / "sofa-english.zip"
    unpack = work / "sofa-english"
    if unpack.exists():
        shutil.rmtree(unpack)
    fetch_archive(url, zip_path, sha256)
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
    shutil.rmtree(unpack, ignore_errors=True)
    zip_path.unlink(missing_ok=True)
    log(f"installed English SOFA model to {target}")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--kind", choices=("source", "model", "english", "tree-digest"), required=True)
    parser.add_argument("--url")
    parser.add_argument("--sha256", help="expected SHA-256: of the archive for a model, of the unpacked tree for the source")
    parser.add_argument("--sofa-dir", required=True)
    parser.add_argument("--work-dir")
    args = parser.parse_args()
    sofa_dir = Path(args.sofa_dir)
    if args.kind == "tree-digest":
        # Maintenance: print the digest to put in the player for a new commit.
        print(tree_sha256(sofa_dir))
        return
    if not args.url or not args.sha256 or not args.work_dir:
        parser.error("--url, --sha256 and --work-dir are required")
    work = Path(args.work_dir)
    work.mkdir(parents=True, exist_ok=True)
    if args.kind == "source":
        install_source(args.url, sofa_dir, work, args.sha256)
    elif args.kind == "english":
        install_english(args.url, sofa_dir, work, args.sha256)
    else:
        install_model(args.url, sofa_dir, work, args.sha256)


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        print(exc, file=sys.stderr, flush=True)
        raise
