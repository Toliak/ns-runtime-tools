from __future__ import annotations

import hashlib
import io
import shutil
import subprocess
import tarfile
import urllib.request
from pathlib import Path

KERNEL_RELEASE = "7.2.12+deb13-cloud-amd64"
KERNEL_PACKAGES = (
    (
        "https://snapshot.debian.org/archive/debian/20261216T213440Z/pool/main/"
        "l/linux-signed-amd64/"
        "linux-binary-7.2.12+deb13-cloud-amd64_7.2.12-1~bpo13+1_amd64.deb",
        "aa6720823145e351d3c817c95fe58d89995a2bcba4978ad2418c36a1c272f795",
    ),
    (
        "https://snapshot.debian.org/archive/debian/20261216T213440Z/pool/main/"
        "l/linux/linux-modules-7.2.12+deb13-cloud-amd64_7.2.12-1~bpo13+1_amd64.deb",
        "2f15b42b88ae56836b5fb3ac74c6cb795047891a5a25e5e69dedf8805b54017d",
    ),
)
KERNEL_CACHE_VERSION = "2"


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _download(url: str, destination: Path, expected_sha256: str) -> None:
    if destination.is_file() and _sha256(destination) == expected_sha256:
        return
    destination.parent.mkdir(parents=True, exist_ok=True)
    partial = destination.with_suffix(destination.suffix + ".part")
    partial.unlink(missing_ok=True)
    try:
        with urllib.request.urlopen(url, timeout=180) as response:
            with partial.open("wb") as handle:
                shutil.copyfileobj(response, handle)
        actual = _sha256(partial)
        if actual != expected_sha256:
            raise RuntimeError(
                f"checksum mismatch for {url}: expected {expected_sha256}, got {actual}"
            )
        partial.replace(destination)
    finally:
        partial.unlink(missing_ok=True)


def _ar_members(path: Path):
    data = path.read_bytes()
    if not data.startswith(b"!<arch>\n"):
        raise RuntimeError(f"not a Debian package archive: {path}")
    offset = 8
    while offset < len(data):
        header = data[offset : offset + 60]
        if len(header) != 60:
            raise RuntimeError(f"truncated Debian package archive: {path}")
        name = header[:16].decode("ascii").strip().rstrip("/")
        size = int(header[48:58].decode("ascii").strip())
        start = offset + 60
        end = start + size
        yield name, data[start:end]
        offset = end + (size % 2)


def _open_data_tar(deb: Path) -> tarfile.TarFile:
    for name, payload in _ar_members(deb):
        if not name.startswith("data.tar"):
            continue
        if name.endswith(".xz"):
            return tarfile.open(fileobj=io.BytesIO(payload), mode="r:xz")
        if name.endswith(".gz"):
            return tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz")
        if name.endswith(".zst"):
            result = subprocess.run(
                ["zstd", "-d", "-c"],
                input=payload,
                capture_output=True,
                check=False,
            )
            if result.returncode != 0:
                stderr = result.stderr.decode(errors="replace")
                raise RuntimeError(f"cannot decompress {name}: {stderr.strip()}")
            return tarfile.open(fileobj=io.BytesIO(result.stdout), mode="r:")
        if name.endswith(".tar") or name == "data.tar":
            return tarfile.open(fileobj=io.BytesIO(payload), mode="r:")
    raise RuntimeError(f"no data archive found in Debian package: {deb}")


def _extract_kernel_package(deb: Path, root: Path) -> None:
    root.mkdir(parents=True, exist_ok=True)
    with _open_data_tar(deb) as archive:
        for member in archive:
            original = member.name.removeprefix("./")
            if original.startswith("usr/lib/modules/"):
                member.name = "lib/modules/" + original[len("usr/lib/modules/") :]
            elif original.startswith("boot/"):
                member.name = original
            else:
                continue
            archive.extract(member, root, filter="data")


def _find_vmlinuz(root: Path, release: str) -> Path:
    candidates = (
        root / "lib" / "modules" / release / "vmlinuz",
        root / "boot" / f"vmlinuz-{release}",
    )
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise RuntimeError(f"kernel image not found for {release} under {root}")


def ensure_kernel(cache: Path) -> tuple[Path, Path, str]:
    cache = cache.resolve()
    root = cache / "kernel" / KERNEL_RELEASE
    marker = root / ".ready"
    expected_marker = (
        "\n".join([*(f"{url} {sha256}" for url, sha256 in KERNEL_PACKAGES), KERNEL_CACHE_VERSION])
        + "\n"
    )
    modules_dir = root / "lib" / "modules" / KERNEL_RELEASE
    if marker.is_file() and modules_dir.is_dir():
        if marker.read_text(errors="replace") == expected_marker:
            vmlinuz = _find_vmlinuz(root, KERNEL_RELEASE)
            return vmlinuz, root, KERNEL_RELEASE

    if root.exists():
        shutil.rmtree(root)
    for url, expected_sha256 in KERNEL_PACKAGES:
        deb = cache / "kernel" / url.rsplit("/", 1)[-1]
        _download(url, deb, expected_sha256)
        _extract_kernel_package(deb, root)
    if not modules_dir.is_dir():
        raise RuntimeError(f"kernel modules directory not found: {modules_dir}")

    result = subprocess.run(
        ["depmod", "-b", str(root), KERNEL_RELEASE],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(f"depmod failed: {result.stderr.strip()}")
    vmlinuz = _find_vmlinuz(root, KERNEL_RELEASE)
    marker.write_text(expected_marker)
    return vmlinuz, root, KERNEL_RELEASE
