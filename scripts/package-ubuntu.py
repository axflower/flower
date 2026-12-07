#!/usr/bin/env python3
"""Build a native Flower IBus .deb on Ubuntu/Debian."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile

from package import (
    PackagingError,
    _dependency_license_bundle,
    _load_metadata,
    _notices_text,
    _resolved_dependencies,
    _rust_std_bundle,
    _safe_component,
    _write_payload,
)


ROOT = Path(__file__).resolve().parents[1]
TARGETS = {"amd64": "x86_64-unknown-linux-gnu", "arm64": "aarch64-unknown-linux-gnu"}


def output(*args: str, cwd: Path = ROOT) -> str:
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def run(*args: str, cwd: Path = ROOT) -> None:
    subprocess.run(args, cwd=cwd, check=True)


def write_control(stage: Path, work: Path, version: str, arch: str) -> None:
    source_fields = (
        "Section: utils\n"
        "Priority: optional\n"
        "Maintainer: Flower contributors\n"
    )
    description = (
        "Description: Offline Pinyin input method for IBus\n"
        " Flower provides Simplified Chinese Pinyin with a built-in lexicon.\n"
    )
    binary_fields = f"Package: flower-ibus\nArchitecture: {arch}\n"
    # dpkg-shlibdeps operates in a Debian source layout. Keep it transient so
    # package builds never modify the source tree's packaging state.
    (work / "debian/control").write_text(
        "Source: flower-ibus\n" + source_fields + "\n" + binary_fields + description,
        encoding="utf-8",
    )
    (stage / "DEBIAN").mkdir()
    control = stage / "DEBIAN/control"
    common_fields = binary_fields + f"Version: {version}\n" + source_fields + description
    control.write_text(common_fields, encoding="utf-8")
    libdir = output("pkg-config", "--variable=libdir", "ibus-1.0")
    # Our build checks this IBus API floor regardless of which symbols happen
    # to be used. The remaining dependencies are derived from the actual ELF.
    (work / "debian/shlibs.local").write_text(
        "libibus-1.0 5 libibus-1.0-5 (>= 1.5.26)\n", encoding="utf-8"
    )
    deps = output(
        "dpkg-shlibdeps", "-O", f"-l{libdir}",
        f"-e{(stage / 'usr/libexec/flower-ibus').relative_to(work)}",
        cwd=work,
    )
    prefix = "shlibs:Depends="
    if not deps.startswith(prefix) or "\n" in deps or not deps[len(prefix):]:
        raise PackagingError("dpkg-shlibdeps did not return a runtime dependency list")
    control.write_text(
        common_fields + f"Depends: ibus (>= 1.5.26), {deps[len(prefix):]}\n"
        + "Recommends: ibus-gtk3\n",
        encoding="utf-8",
    )


def build(destination: Path) -> Path:
    arch = output("dpkg", "--print-architecture")
    target = TARGETS.get(arch)
    if target is None:
        raise PackagingError(f"Unsupported Debian architecture: {arch}")
    rustc = output("rustc", "-vV")
    if f"host: {target}" not in rustc.splitlines():
        raise PackagingError(f"Use a native Rust toolchain for {target}")
    metadata, root, packages = _load_metadata(output(
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--features", "linux-ibus", "--filter-platform", target,
    ))
    version = _safe_component(root["version"], "包版本")
    dest = destination / f"flower-ibus_{version}_{arch}.deb"
    if os.path.lexists(dest):
        raise PackagingError(f"Output already exists: {dest}")
    target_dir = Path(metadata["target_directory"])
    dependencies = _resolved_dependencies(metadata, root["id"], packages)
    dep_files, dep_notices = _dependency_license_bundle(dependencies)
    std_files, std_notices = _rust_std_bundle(
        Path(output("rustc", "--print", "sysroot")), rustc.splitlines()[0]
    )

    run(
        "cargo", "build", "--locked", "--release", "--features", "linux-ibus",
        "--bin", "flower-ibus", "--target", target,
    )
    destination.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".flower-deb-", dir=destination) as tmp:
        work = Path(tmp)
        stage = work / "debian/flower-ibus"
        # Use the same file layout as a direct `make install-ibus`.
        run("make", "install-ibus", "PREFIX=/usr", f"DESTDIR={stage}",
            f"CARGO_TARGET_DIR={target_dir / target}")
        write_control(stage, work, version, arch)
        _write_payload(stage / "usr/share/doc/flower-ibus", {
            "README.md": (ROOT / "docs/linux-ibus.md").read_bytes(),
            "copyright": (
                b"Flower is distributed under MIT OR Apache-2.0.\n"
                b"Project license texts: LICENSE-MIT and LICENSE-APACHE.\n"
                b"See THIRD-PARTY-NOTICES.md for bundled Rust code.\n"
            ),
            "LICENSE-MIT": (ROOT / "LICENSE-MIT").read_bytes(),
            "LICENSE-APACHE": (ROOT / "LICENSE-APACHE").read_bytes(),
            "THIRD-PARTY-NOTICES.md": _notices_text(
                dep_notices, std_notices, platform_label=f"Ubuntu {arch}"
            ),
            **dep_files,
            **std_files,
        })
        package = work / dest.name
        run("dpkg-deb", "--root-owner-group", "--build", str(stage), str(package))
        # Publish without replacing a pre-existing package (including a symlink).
        os.link(package, dest)
    return dest


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path, default=ROOT / "dist")
    args = parser.parse_args()
    try:
        os.umask(0o022)
        print(build(args.output_dir.expanduser().resolve()))
    except (PackagingError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Flower: {error}\n")
