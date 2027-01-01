"""Compile a locked release inventory. No downloads, filesystem paths or device limits."""
import argparse
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
from struct import pack

ROOT = Path(__file__).resolve().parents[2]
LOCK = ROOT / "tools/compat/models.lock.json"
ARCH = ("tiny", "base-memory", "base")
CHANNEL = (None, "Release", "Release Android", "Release Desktop", "Nightly")
ROLES = ("model", "lexicalShortlist", "vocab", "srcVocab", "trgVocab")
ROLE_MAX_BYTES = (96 << 20, 32 << 20, 8 << 20, 8 << 20, 8 << 20)
ROLE_AFFIX = (
    ("model.", ".intgemm.alphas.bin"),
    ("lex.50.50.", ".s2t.bin"),
    ("vocab.", ".spm"),
    ("srcvocab.", ".spm"),
    ("trgvocab.", ".spm"),
)
ORDER = ((0, 1, 2), (1, 0, 2), (2, 1, 0))
MAX_CATALOG = 4 << 20
MAX_RECORDS = 16384
MAX_ORDER_LEN = 128


def string(s):
    b = s.encode()
    if not 0 < len(b) <= 255 or b"\0" in b:
        raise ValueError("invalid string")
    return pack("<B", len(b)) + b


def record(kind, body):
    return pack("<HI", kind, len(body)) + body


def layout(m):
    files = m["files"]
    if set(files) not in (set(ROLES[:3]), set(ROLES[:2] + ROLES[3:])):
        raise ValueError("invalid roles")
    raw = pack("<B", len(files))
    names = b""
    identifier = None
    for role, name in enumerate(ROLES):
        if name in files:
            f = files[name]
            digest = bytes.fromhex(f["sha256"])
            size = f["size"]
            if len(digest) != 32 or not 0 < size <= ROLE_MAX_BYTES[role]:
                raise ValueError(name)
            fname = Path(f["path"]).name.removesuffix(".gz")
            prefix, suffix = ROLE_AFFIX[role]
            if not (fname.startswith(prefix) and fname.endswith(suffix)):
                raise ValueError(f"invalid filename for {name}: {fname}")
            model_id = fname[len(prefix):len(fname) - len(suffix)]
            if not model_id or (identifier is not None and identifier != model_id):
                raise ValueError(f"mismatched model identifier in {fname}")
            identifier = model_id
            raw += pack("<BQ", role, size) + digest
            names += string(fname)
    return sha256(raw).digest(), raw, names


def compile_catalog(models, profile="mac", revision=1, policy=None):
    """Keep every direction, even if its entire candidate list is unapproved."""
    policy = policy or {}
    if not models:
        raise ValueError("empty catalog")
    if profile not in ("mac", "mobile", "glasses", "test-all", "test-mobile"):
        raise ValueError(profile)
    allowed = {"Release"}
    if profile == "mac":
        allowed.add("Release Desktop")
    if profile == "test-mobile":
        allowed.add("Release Android")
    approvals = set(policy.get("approve", []))
    deny = set(policy.get("deny", []))
    if (approvals | deny) - models.keys() or approvals & deny:
        raise ValueError("unknown or conflicting approval")
    records = []
    directions = defaultdict(list)
    ids = {}
    tiers = {}
    physical = {}
    for idx, k in enumerate(sorted(models)):
        m = models[k]
        s, t = m["sourceLanguage"], m["targetLanguage"]
        if s == t:
            raise ValueError(f"identity direction in catalog: {k}")
        if k != s + "-" + t + "--" + m["version"]:
            raise ValueError(k)
        cid, desc, names = layout(m)
        arch = ARCH.index(m["architecture"])
        if cid in physical and physical[cid] != arch:
            raise ValueError(f"conflicting architecture for content id of {k}")
        physical[cid] = arch
        channel = CHANNEL.index(m["releaseStatus"])
        ok = (k in approvals or profile == "test-all" or m["releaseStatus"] in allowed) and k not in deny
        tier = ARCH.index(policy.get("tier", {}).get(k, m["architecture"]))
        ids[k] = idx
        tiers[k] = tier
        directions[s, t].append((tier, k))
        records.append(record(1, pack("<I", idx) + string(s) + string(t) + string(m["version"])
                              + cid + bytes((arch, channel, tier, ok)) + desc + names))
    orders = dict(policy.get("order", {}))
    for (s, t), candidates in sorted(directions.items()):
        if not 0 < len(candidates) <= MAX_ORDER_LEN:
            raise ValueError(f"candidate count out of range for {s}-{t}")
        for request, order in enumerate((ORDER[{"mac": 2, "glasses": 0}.get(profile, 1)], *ORDER)):
            key = f"{s}-{t}/" + ("auto", "fast", "balanced", "quality")[request]
            keys = orders.pop(key, None)
            if keys is None:
                if len(set(tier for tier, _ in candidates)) != len(candidates):
                    raise ValueError(f"need explicit ordering for {key}")
                keys = [k for tier in order for actual, k in candidates if tier == actual]
            if sorted(keys) != sorted(k for _, k in candidates):
                raise ValueError(key)
            if request > 0:
                ranks = [order.index(tiers[k]) for k in keys]
                if ranks != sorted(ranks):
                    raise ValueError(f"non-monotonic tier order for {key}")
            records.append(record(2, string(s) + string(t) + pack("<BH", request, len(keys))
                                  + b"".join(pack("<I", ids[k]) for k in keys)))
    if orders or policy.get("tier", {}).keys() - models.keys() or policy.keys() - {"approve","deny","tier","order"}:
        raise ValueError("unknown policy")
    if len(records) > MAX_RECORDS:
        raise ValueError("too many catalog records")
    payload = b"".join(records)
    if 56 + len(payload) > MAX_CATALOG:
        raise ValueError("catalog exceeds maximum size")
    head = pack("<4sHHIIQ", b"TRIN", 1, 1, 56 + len(payload), len(records), revision)
    return head + sha256(head + payload).digest() + payload


BASE_CDN = "https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data"


def export_downloads_manifest(models, profile="test-mobile"):
    """Export compact JSON download metadata matching the approved models in compile_catalog."""
    allowed = {"Release"}
    if profile == "mac":
        allowed.add("Release Desktop")
    if profile == "test-mobile":
        allowed.add("Release Android")
    items = []
    seen = set()
    for k in sorted(models):
        m = models[k]
        if profile != "test-all" and m["releaseStatus"] not in allowed:
            continue
        cid, _, _ = layout(m)
        hex_id = cid.hex()
        if hex_id in seen:
            continue
        seen.add(hex_id)
        files = []
        total_bytes = 0
        for role in ROLES:
            if role in m["files"]:
                f = m["files"][role]
                name = Path(f["path"]).name.removesuffix(".gz")
                files.append({
                    "name": name,
                    "path": f["path"],
                    "size": f["size"],
                    "sha256": f["sha256"],
                })
                total_bytes += f["size"]
        items.append({
            "content": hex_id,
            "source": m["sourceLanguage"],
            "target": m["targetLanguage"],
            "version": m["version"],
            "architecture": m["architecture"],
            "totalBytes": total_bytes,
            "files": files,
        })
    return {"baseUrl": BASE_CDN, "models": items}


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("output", type=Path)
    p.add_argument("--lock", type=Path, default=LOCK)
    p.add_argument("--profile", default="mac")
    p.add_argument("--revision", type=int, default=1)
    p.add_argument("--policy", type=Path)
    p.add_argument("--downloads-json", type=Path, default=None,
                   help="Also export matching downloads.json for mobile example apps")
    p.add_argument("--overwrite", action="store_true")
    args = p.parse_args()
    models = json.loads(args.lock.read_bytes())["models"]
    data = compile_catalog(models, args.profile, args.revision,
                           json.loads(args.policy.read_bytes()) if args.policy else None)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    if args.overwrite:
        args.output.write_bytes(data)
    else:
        with args.output.open("xb") as f:
            f.write(data)
    if args.downloads_json is not None:
        args.downloads_json.parent.mkdir(parents=True, exist_ok=True)
        manifest = export_downloads_manifest(models, args.profile)
        args.downloads_json.write_text(
            json.dumps(manifest, ensure_ascii=False, separators=(",", ":")) + "\n",
            encoding="utf-8",
        )
    print(len(models), len(data), sha256(data).hexdigest())
