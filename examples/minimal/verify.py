"""Run the two explicitly trusted examples against the same v1 contract."""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile

# Leave a verified distribution unchanged, including when run without -B.
sys.dont_write_bytecode = True
from prepare import CONTRACT, HERE, RUST, samples


class ContractError(ValueError):
    """Only locally defined diagnostics can be shown without program output or paths."""


def require(condition, message):
    if not condition:
        raise ContractError(message)


def rpc(program, root, method, params, error=False):
    request = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}
    env = {"HOME": str(root), "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8",
           "AGENTDROME_HOME": str(root), "AGENTDROME_HOST": str(root / "unused"),
           "AGENTDROME_PLUGIN_DATA": str(root)}
    frame = subprocess.run([program.resolve(strict=True)], env=env, cwd=root, timeout=5, check=True,
                           stderr=subprocess.DEVNULL, stdout=subprocess.PIPE,
                           input=(json.dumps(request) + "\n").encode()).stdout
    require(len(frame) <= 8 * 1024 * 1024 and frame.count(b"\n") == 1 and frame.endswith(b"\n"),
            "Expected one complete frame")
    reply = json.loads(frame.decode("utf-8"))
    key = "error" if error else "result"
    require(set(reply) == {"jsonrpc", "id", key} and reply["jsonrpc"] == "2.0" and reply["id"] == 1,
            "Unexpected JSON-RPC response")
    if error:
        require(type(reply[key]["code"]) is int and isinstance(reply[key]["message"], str),
                "Expected a structured error")
    return reply[key]


def normalized(manifest):
    m = {"apps": [], "requires": [], "permissions": [], "description": "", **manifest}
    m["capabilities"] = [{"resource": "", "description": "", "presentation": "", "version": 1, **c}
                         for c in m["capabilities"]]
    return m


def verify(program, manifest):
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        actual = rpc(program, root, "manifest", {})
        require(normalized(actual) == normalized(manifest), "Contract drift")
        call = {"capability": CONTRACT["capability"]["id"], "node": "local", "local_node": "local",
                "role": "standalone", "app": "", "instance": "default", "phase": "query"}
        for case in CONTRACT["cases"]:
            result = rpc(program, root, "invoke", dict(call, input=case["input"]))
            require(result == case["result"], "Unexpected result")
        for invalid in CONTRACT["invalid"]:
            rpc(program, root, "invoke", dict(call, input=invalid), error=True)
        for delta in ({"instance": "other"}, {"phase": "apply"}, {"capability": "unknown"}):
            rpc(program, root, "invoke", dict(call, input={"value": 7}, **delta), error=True)
        return manifest["id"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rust", type=Path, default=HERE / RUST)
    parser.add_argument("--trust", action="store_true", required=True,
                        help="Run only after reviewing both programs")
    args = parser.parse_args()
    try:
        print(json.dumps({"verified": [verify(*pair) for pair in samples(args.rust)]}))
    except ContractError as error:
        parser.exit(1, f"{error}\n")
    except subprocess.TimeoutExpired:
        parser.exit(1, "The sample program timed out.\n")
    except (OSError, subprocess.SubprocessError):
        parser.exit(1, "Cannot run the sample program. Check executables and permissions.\n")
    except (ValueError, KeyError, TypeError, RecursionError):
        parser.exit(1, "Invalid sample reply or compatibility.json.\n")
