"""Package a native agkit build and generate its distribution metadata."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tarfile
from tempfile import TemporaryDirectory
import tomllib
import zipfile


ROOT = Path(__file__).resolve().parents[1]
TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
)
WINDOWS = "x86_64-pc-windows-msvc"
WINGET_SCHEMA = "1.28.0"


def package_name(version, target):
    extension = "zip" if target == WINDOWS else "tar.gz"
    return f"agkit-{version}-{target}.{extension}"


def smoke_test(directory, executable, version):
    binary = str(directory / executable)

    def run(*args):
        return subprocess.check_output([binary, *args], text=True, timeout=30)

    def run_json(*args):
        response = json.loads(run("--json", *args))
        if response["status"] != "success" or response["code"] != "ok":
            raise ValueError(f"Packaged agkit returned {response}")
        return response["data"]

    if run("--version").strip() != f"agkit {version}":
        raise ValueError("Packaged agkit version does not match Cargo.toml")
    if "Usage: agkit" not in run("--help"):
        raise ValueError("Packaged agkit did not display CLI help")
    if not run_json("p", "l")["providers"]:
        raise ValueError("Packaged agkit has an empty provider catalog")
    if run_json("--data-dir", str(directory / "data"), "s", "l")["sessions"]:
        raise ValueError("Packaged agkit did not initialize an empty session store")


def pack(version, target, binary, output):
    output.mkdir(parents=True, exist_ok=True)
    executable = "agkit.exe" if target == WINDOWS else "agkit"
    files = {executable: binary, "LICENSE": ROOT / "LICENSE"}

    # Only export the package once the executable inside it passes the smoke checks.
    with TemporaryDirectory(dir=output) as temporary:
        directory = Path(temporary)
        archive_path = directory / package_name(version, target)
        if target == WINDOWS:
            with zipfile.ZipFile(archive_path, "w", zipfile.ZIP_DEFLATED) as archive:
                for name, source in files.items():
                    archive.write(source, name)
            with zipfile.ZipFile(archive_path) as archive:
                archive.extractall(directory)
        else:
            with tarfile.open(archive_path, "w:gz") as archive:
                for name, source in files.items():
                    archive.add(source, arcname=name)
            with tarfile.open(archive_path) as archive:
                archive.extractall(directory, filter="data")
        smoke_test(directory, executable, version)
        archive_path.replace(output / archive_path.name)


def write_distribution(version, repository, assets, output):
    owner, _ = repository.split("/")
    homepage = f"https://github.com/{repository}"
    download = f"{homepage}/releases/download/v{version}"
    checksums = {}
    for target in TARGETS:
        name = package_name(version, target)
        with (assets / name).open("rb") as archive:
            checksums[target] = hashlib.file_digest(archive, "sha256").hexdigest()

    formula_dir = output / "Formula"
    formula_dir.mkdir(parents=True, exist_ok=True)
    arm, intel = TARGETS[:2]
    (formula_dir / "agkit.rb").write_text(f'''\
class Agkit < Formula
  desc "Run a shared chat across local agent CLIs"
  homepage "{homepage}"
  version "{version}"
  license any_of: ["MIT", "Apache-2.0"]
  depends_on :macos

  on_arm do
    url "{download}/{package_name(version, arm)}"
    sha256 "{checksums[arm]}"
  end

  on_intel do
    url "{download}/{package_name(version, intel)}"
    sha256 "{checksums[intel]}"
  end

  def install
    bin.install "agkit"
    prefix.install "LICENSE"
  end

  test do
    assert_match "agkit #{{version}}", shell_output("#{{bin}}/agkit --version")
  end
end
''', encoding="utf-8")

    package_id = f"{owner}.Agkit"
    manifests = output / "manifests" / owner[0].lower() / owner / "Agkit" / version
    manifests.mkdir(parents=True, exist_ok=True)
    common = f"PackageIdentifier: {package_id}\nPackageVersion: '{version}'\n"
    manifest_data = {
        "version": ("", "DefaultLocale: en-US\n"),
        "defaultLocale": (".locale.en-US", f"""\
PackageLocale: en-US
Publisher: {owner}
PublisherUrl: https://github.com/{owner}
PackageName: agkit
PackageUrl: {homepage}
License: MIT OR Apache-2.0
LicenseUrl: {homepage}/blob/v{version}/LICENSE
ShortDescription: Run a shared chat across local agent CLIs
"""),
        "installer": (".installer", f"""\
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: agkit.exe
  PortableCommandAlias: agkit
Installers:
- Architecture: x64
  InstallerUrl: {download}/{package_name(version, WINDOWS)}
  InstallerSha256: {checksums[WINDOWS].upper()}
"""),
    }
    for kind, (suffix, data) in manifest_data.items():
        schema = f"https://aka.ms/winget-manifest.{kind}.{WINGET_SCHEMA}.schema.json"
        (manifests / f"{package_id}{suffix}.yaml").write_text(
            f"# yaml-language-server: $schema={schema}\n\n"
            f"{common}{data}ManifestType: {kind}\nManifestVersion: {WINGET_SCHEMA}\n",
            encoding="utf-8",
        )

    (assets / "SHA256SUMS").write_text(
        "".join(f"{digest}  {package_name(version, target)}\n"
                for target, digest in checksums.items()),
        encoding="utf-8",
        newline="\n",
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    package = commands.add_parser("pack")
    package.add_argument("--target", choices=TARGETS, required=True)
    package.add_argument("--binary", type=Path, required=True)
    package.add_argument("--output", type=Path, required=True)
    prepare = commands.add_parser("prepare")
    prepare.add_argument("--repository", required=True)
    prepare.add_argument("--assets", type=Path, required=True)
    prepare.add_argument("--output", type=Path, required=True)
    prepare.add_argument("--tag")
    args = parser.parse_args()

    with (ROOT / "Cargo.toml").open("rb") as cargo:
        version = tomllib.load(cargo)["package"]["version"]
    if args.command == "pack":
        pack(version, args.target, args.binary, args.output)
        return

    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        parser.error("Distribution supports stable versions in the form X.Y.Z")
    if args.tag is not None and args.tag != f"v{version}":
        parser.error(f"Tag {args.tag} must match Cargo.toml version v{version}")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9-]{0,31}/[A-Za-z0-9_.-]+", args.repository):
        parser.error("Repository must be a GitHub owner/name")
    write_distribution(version, args.repository, args.assets, args.output)


if __name__ == "__main__":
    main()
