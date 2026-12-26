"""Copy two reviewed sample files and write a local declaration. No code execution."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil

HERE = Path(__file__).resolve().parent
RUST = "agentdrome-example-rust"
try:
    CONTRACT = json.loads((HERE / "compatibility.json").read_text(encoding="utf-8"))
except (OSError, ValueError, RecursionError):
    raise SystemExit("Cannot read the example compatibility.json file") from None


def samples(rust):
    sources = {"minimal-rust": rust, "minimal-python": HERE / "python.py"}
    for item in CONTRACT["examples"]:
        manifest = dict(item, protocol=CONTRACT["protocol"], instances=CONTRACT["instances"],
                        capabilities=[CONTRACT["capability"]])
        yield sources[item["id"]], manifest


def prepare(destination, rust):
    destination.mkdir(mode=0o700)
    entries = []
    for source, manifest in samples(rust):
        if source.is_symlink() or not source.is_file():
            raise ValueError("Build and review the two example programs first")
        name = RUST if manifest["id"] == "minimal-rust" else "python.py"
        program = destination / name
        with source.open("rb") as src, program.open("xb") as dst:
            shutil.copyfileobj(src, dst)
        program.chmod(0o700)
        entries.append({"file": name, "sha256": hashlib.sha256(program.read_bytes()).hexdigest(),
                        "manifest": manifest})
    index = destination / "index.json"
    data = {"schema": 1, "source": "offline-examples", "plugins": entries}
    index.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    index.chmod(0o600)
    return index


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="New private directory")
    parser.add_argument("--rust", type=Path, default=HERE / RUST)
    args = parser.parse_args()
    try:
        print(prepare(args.directory, args.rust))
    except FileExistsError:
        parser.exit(1, "Choose a new directory for the example index.\n")
    except OSError:
        parser.exit(1, "Cannot copy the sample programs. Check input and destination permissions.\n")
    except (ValueError, KeyError, TypeError):
        parser.exit(1, "Check the sample programs and compatibility.json before preparing the index.\n")
