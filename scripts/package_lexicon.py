#!/usr/bin/env python3
"""把内置扩展词表打成一个可独立升级的 Flower 词库包。

输入：`data/lexicon/*.tsv`（三列 TSV：读音、文本、正整数权重，与内置词表同格式）。
输出：`flower-lexicon-<版本>.bin` 与其侧车 `flower-lexicon-<版本>.bin.sha256`
（内容为 `<哈希>  <文件名>`）。设置页的「更新词库」按同样的文件名从 gitcode
发布附件下载并校验，因此这里生成的名字与侧车格式必须与发布保持一致。

只使用 Python 标准库，不需要安装任何依赖。
"""

from __future__ import annotations

import argparse
import hashlib
import re
import sys
from pathlib import Path
from typing import Sequence

if __package__:
    from . import package as artifacts
else:
    import package as artifacts

REPO_ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SOURCE = REPO_ROOT / "data" / "lexicon"
DEFAULT_OUTPUT = REPO_ROOT / "dist"
CRATE_MANIFEST = REPO_ROOT / "Cargo.toml"
PACKAGE_PREFIX = "flower-lexicon-"
# 与 src/lexicon_update.rs 的上限一致：超过上限的词库包不会被输入法读取。
MAX_PACKAGE_BYTES = 32 * 1024 * 1024
MAX_PACKAGE_LINES = 200_000
MAX_WEIGHT = 0xFFFFFFFF


PackagingError = artifacts.PackagingError


def crate_version() -> str:
    """读取 Cargo.toml 的版本号，作为词库包版本。"""
    text = CRATE_MANIFEST.read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', text, re.MULTILINE)
    if not match:
        raise PackagingError("无法从 Cargo.toml 读取版本号，请用 --version 指定。")
    return match.group(1)


def plain_version(value: str) -> bool:
    """只接受 X.Y.Z，与设置程序解析发布 tag 的规则一致。"""
    parts = value.split(".")
    return len(parts) == 3 and all(
        re.fullmatch(r"0|[1-9][0-9]{0,9}", part) and int(part) <= 0xFFFFFFFF
        for part in parts
    )


def valid_reading(reading: str) -> bool:
    """读音必须是小写 ASCII 音节，用英文单引号分音（与引擎解析一致）。"""
    return len(reading) <= 256 and re.fullmatch(r"[a-z]+(?:'[a-z]+)*", reading) is not None


def read_rows(path: Path) -> list[str]:
    """读取一个词表文件并逐行校验，返回规范化的三列行。"""
    try:
        raw = path.read_text(encoding="utf-8-sig")
    except UnicodeDecodeError as error:
        raise PackagingError(f"{path.name} 不是有效的 UTF-8 文本：{error}") from error
    rows: list[str] = []
    for number, line in enumerate(raw.split("\n"), start=1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        fields = line.split("\t")
        if len(fields) != 3:
            raise PackagingError(f"{path.name}:{number} 需要读音、文本、权重三列 Tab 分隔。")
        reading, text, weight = (field.strip() for field in fields)
        if not valid_reading(reading):
            raise PackagingError(
                f"{path.name}:{number} 读音必须是小写拼音，用英文单引号分音。"
            )
        if not text or re.search(r"[\x00-\x1f\x7f-\x9f]", text):
            raise PackagingError(f"{path.name}:{number} 文本为空或含控制字符。")
        if not weight.isascii() or not weight.isdigit():
            raise PackagingError(f"{path.name}:{number} 权重必须是正整数。")
        significant = weight.lstrip("0")
        value = int(significant) if 1 <= len(significant) <= 10 else 0
        if not 0 < value <= MAX_WEIGHT:
            raise PackagingError(f"{path.name}:{number} 权重必须大于 0 且不超过 {MAX_WEIGHT}。")
        rows.append(f"{reading}\t{text}\t{value}")
    return rows


def _publish_pair(
    package: Path, payload: bytes, checksum: Path, sidecar: bytes, force: bool
) -> None:
    """先暂存两份文件。同版本互斥，任一发布步骤失败时尝试恢复旧文件。"""
    directory = package.parent
    directory.mkdir(parents=True, exist_ok=True)
    stage = directory / f".{package.name}.staging"
    try:
        stage.mkdir(mode=0o700)
    except FileExistsError as error:
        raise PackagingError(f"同版本正在打包或有待恢复文件，请检查 {stage}。") from error

    targets = (package, checksum)
    published: list[artifacts.PublishedFile] = []
    backups: list[tuple[Path, Path]] = []
    retain_stage = False
    try:
        existing = {}
        for target in targets:
            if artifacts._exists_even_dangling(target):
                if not force:
                    raise PackagingError(f"{target} 已存在，确认要覆盖时加 --force。")
                existing[target] = artifacts._file_identity(target, "已有词库产物")
        (stage / package.name).write_bytes(payload)
        (stage / checksum.name).write_bytes(sidecar)

        # Move the originals aside instead of truncating them. Never follow
        # links or overwrite a file that appeared during staging or rollback.
        for target, identity in existing.items():
            if artifacts._file_identity(target, "已有词库产物") != identity:
                raise PackagingError(f"{target} 已被替换，已停止打包。")
            backup = stage / (target.name + ".previous")
            target.rename(backup)
            backups.append((backup, target))
        for target in targets:
            published.append(artifacts._publish_no_overwrite(stage / target.name, target))
    except BaseException as error:
        # A second interruption during recovery must not erase the backups.
        retain_stage = bool(backups)
        issues = artifacts._rollback_published(published)
        for backup, target in reversed(backups):
            try:
                artifacts._publish_no_overwrite(backup, target)
            except (OSError, PackagingError) as restore_error:
                issues.append(f"{target.name} 恢复失败，备份保留在 {backup}。{restore_error}")
        retain_stage = bool(issues and backups)
        if issues:
            raise PackagingError(f"{error}。{'。'.join(issues)}") from error
        raise
    finally:
        if not retain_stage:
            artifacts._cleanup_staging(stage)


def build_package(
    version: str, source: Path, output_dir: Path, force: bool = False
) -> tuple[Path, Path, int]:
    """合并 source 下的词表，写出词库包与侧车，返回两者路径和条目数。"""
    if not plain_version(version):
        raise PackagingError(f"词库版本必须是 X.Y.Z：{version}")
    if not source.is_dir():
        raise PackagingError(
            f"词表目录不存在：{source}；内置扩展词表尚未提供，跳过词库打包。"
        )
    files = sorted(path for path in source.glob("*.tsv") if path.is_file())
    rows: list[str] = []
    for path in files:
        rows.extend(read_rows(path))
    if not rows:
        raise PackagingError(f"{source} 下没有可读的词表条目，未生成词库包。")
    if len(rows) > MAX_PACKAGE_LINES:
        raise PackagingError(
            f"合并后有 {len(rows)} 条，超过输入法读取上限 {MAX_PACKAGE_LINES} 条。"
        )
    payload = ("\n".join(rows) + "\n").encode("utf-8")
    if len(payload) > MAX_PACKAGE_BYTES:
        raise PackagingError(
            f"词库包 {len(payload)} 字节，超过输入法读取上限 {MAX_PACKAGE_BYTES} 字节。"
        )
    name = f"{PACKAGE_PREFIX}{version}.bin"
    package = output_dir / name
    checksum = output_dir / f"{name}.sha256"
    digest = hashlib.sha256(payload).hexdigest()
    _publish_pair(package, payload, checksum, f"{digest}  {name}\n".encode("utf-8"), force)
    return package, checksum, len(rows)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        usage="%(prog)s [选项]",
        description=(
            "把 data/lexicon 下的内置扩展词表合并为一个纯文本词库包，"
            "并生成同名 .sha256 侧车。"
        ),
        epilog=(
            "默认词表目录是仓库的 data/lexicon，默认输出到仓库根目录的 dist/；"
            "已有输出文件时拒绝覆盖，除非加 --force。"
        ),
    )
    parser.add_argument(
        "--version",
        metavar="X.Y.Z",
        help="词库包版本（默认取 Cargo.toml 的版本号）",
    )
    parser.add_argument(
        "--source",
        type=Path,
        metavar="目录",
        default=DEFAULT_SOURCE,
        help="扩展词表目录（默认：仓库 data/lexicon）",
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        metavar="目录",
        default=DEFAULT_OUTPUT,
        help="词库包与侧车的输出目录（默认：仓库 dist）",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="覆盖已有的普通文件，失败时尝试恢复原词库和校验文件",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        version = args.version or crate_version()
        package, checksum, rows = build_package(
            version, args.source, args.output_dir, args.force
        )
    except PackagingError as error:
        print(f"错误：{error}", file=sys.stderr)
        return 1
    except OSError as error:
        print(f"错误：词库包文件操作失败：{error}", file=sys.stderr)
        return 1
    print(f"已生成：{package}")
    print(f"校验值：{checksum}")
    print(f"条目：{rows} 条，版本：{version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
