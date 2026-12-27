#!/usr/bin/env python3
"""Certify that a snapshot push manifest carries exactly the local tree's
difference from the exact remote parent. Content inventory, not mtimes.

Why this exists (26 Dec 2026, head 3691f51): round-2 fixes edited
demo.rs, life.rs, tick.rs and deckview/tests/save_state.js, but the
21-file snapshot manifest omitted all four. Local CI compiled the dirty
local tree (where the edits existed) and passed; GitHub CI compiled the
pushed snapshot on a clean checkout and failed.

Round-3 audit H4 then showed the first version of this checker could
still certify different bytes from the tested tree: a path in any later
sync entry was exempt forever (re-edit it, submit only the repair bundle,
exit 0), deletions and renames were ignored, mtime games and clock skew
hid edits, and path/suffix exemptions (deckview/assets/, imgs/, .bin)
hid text files. This version removes all of that:

* No mtimes, no epoch override, no path or suffix exemptions. Every
  tracked or unignored file is inventoried by content hash and mode,
  whatever its name or location. A tracked or unignored generated
  *text* file is in scope and must be pushed.
* Gitignored text files are inventoried too (round-3 H4 residual: a
  new source file hidden by an ignore rule was invisible, so local CI
  could test bytes the snapshot never carried). Every gitignored text
  file outside the known build roots is inventoried regardless of
  extension or name -- extensionless helpers, .cargo/config, .svg,
  .csv and .wgsl included; an extension allowlist and build-output
  directory names at any depth (src/target/, src/dist/) were the
  Medium residual this replaced. The baseline records the gitignored
  text set attested as known generated output at bootstrap
  (`ignored_inventory`); a gitignored text file that is new since
  that attestation, or whose bytes changed, is a difference and fails
  omission unless pushed. Unchanged attested generated files pass, so
  the generated flood does not break a normal bundle. Only the
  ignored scan is filtered, and only two ways: (1) known build roots
  -- target/, dist/ or node_modules/ directly under the repo root or
  a project root (a directory holding a tracked/unignored Cargo.toml
  or package.json, or one in the baseline/remote tree; a gitignored
  manifest cannot mint a root to hide behind, and text under
  __pycache__/ is inventoried like anywhere else); (2) files proven
  binary (a NUL byte or invalid UTF-8, detected streaming with early
  exit, so the binary/icon flood is never hashed whole). There is no
  size cap: a cap would be a hiding place for large text, and
  streaming bounds memory instead. Unignored files under a build
  root are still inventoried like everything else. To start tracking
  an attested generated file, remove its ignore rule and push it with
  .gitignore; to attest legitimately regenerated output instead of
  pushing it, re-bootstrap the baseline (which lists every attested
  gitignored text path loudly). A baseline written before this
  inventory existed fails closed until re-bootstrapped, and a
  baseline attested under a narrower scan will list the newly
  visible generated text as omitted until it is re-bootstrapped.
* The baseline is a content inventory of the exact remote parent
  (<repo>.push-baseline.json beside the repo), bootstrapped from the
  GitHub recursive tree for a known commit, then advanced stack by
  stack: each landed snapshot is applied to the baseline only when its
  commit is the next sync-record entry and its recorded paths match the
  hashed manifest exactly. A path pushed in a failed bundle is therefore
  NOT exempt afterwards: re-edit it and the hash diff flags it again.
* The manifest is hashed (v2). Editing a listed file after the manifest
  was written, or during local CI generation/tests, fails the recheck.
* Snapshot pushes carry UTF-8 text only and cannot delete. A deletion
  or a changed/added binary therefore fails unless the manifest
  declares it explicitly (`delete` / `external` lines, printed loudly):
  those need a separate agreed step, never a silent pass. Generated
  text may not hide behind `external`.
* The CI-green marker advances only through --advance-marker, which
  requires the commit to be in the sync record and requires matching
  CI evidence arguments (run id, job id, artefact id, artefact head
  SHA == commit, conclusion success). Evidence is recorded in the
  marker for audit; this tool is offline and cannot query GitHub, so
  the coordinator must copy the evidence from the real run.

Coordinator workflow for one checkpoint push:
  1. Write the plain paths file for the snapshot push as before.
  2. check-push-manifest.py --write-manifest --paths-file PATHS \
         --out MANIFEST [--delete P]... [--external P]...
  3. PUSH_MANIFEST=MANIFEST local-ci.sh   (checks before AND after;
     the end recheck catches bytes changed by generate/test)
  4. Snapshot-push the plain paths file; confirm the commit landed.
  5. check-push-manifest.py --apply-manifest MANIFEST --commit SHA
     (advances the baseline inventory to that remote parent)
  6. When GitHub CI packaging is green for SHA:
     check-push-manifest.py --advance-marker --commit SHA \
         --ci-run-id N --ci-job-id N --artefact-id N \
         --artefact-head-sha SHA --conclusion success

Bootstrap (once, or to rebuild after a separate deletion/binary step):
  check-push-manifest.py --bootstrap-baseline --commit SHA \
      --remote-tree TREE.json
where TREE.json is the GitHub recursive tree response for SHA
(GET /repos/{owner}/{repo}/git/trees/{sha}?recursive=1). That is the
exact remote inventory; prefer it. --from-local-tree exists for when no
tree fetch is possible and requires --confirm-local-equals-remote: it
trusts the local tree to equal the remote at SHA, so use it only
immediately after a green push with no further edits.

Manifest v2 format, one entry per line ('#' comments allowed):
  push     <sha256> <mode> <path>   text file carried by the snapshot
  delete   <path>                   deleted locally; separate step
  external <sha256> <mode> <path>   binary; separate step / CI-regenerated
Modes are git modes: 100644, 100755 or 120000 (symlink).
"""
import argparse
import codecs
import hashlib
import json
import os
import stat
import subprocess
import sys
import time

MANIFEST_HEADER = "# voidglass push manifest v2"
HEX = set("0123456789abcdef")
# Known build-output directories, but only directly under a known
# build root: the repo root, or a project root (see known_build_roots).
# A target/ or dist/ component deeper in the tree (src/target/) is
# source territory, not a build root. Applies only to the ignored
# scan; an unignored file under a build root is still inventoried.
BUILD_OUTPUT_DIRS = {"target", "dist", "node_modules"}
# A directory holding one of these (tracked/unignored, or in the
# baseline/remote tree) is a project root whose build-output
# directories are known. A gitignored manifest does not count.
PROJECT_MANIFESTS = {"Cargo.toml", "package.json"}
SCAN_CHUNK = 65536


class Fail(Exception):
    pass


def sibling(repo, suffix):
    return os.path.join(os.path.dirname(repo),
                        os.path.basename(repo) + suffix)


def is_text(data):
    if b"\0" in data:
        return False
    try:
        data.decode("utf-8")
    except UnicodeDecodeError:
        return False
    return True


def file_entry(full):
    """Inventory entry for one local path, or None if absent."""
    try:
        st = os.lstat(full)
    except FileNotFoundError:
        return None
    if stat.S_ISLNK(st.st_mode):
        data = os.fsencode(os.readlink(full))
        mode = "120000"
    elif stat.S_ISREG(st.st_mode):
        with open(full, "rb") as fh:
            data = fh.read()
        mode = "100755" if st.st_mode & 0o111 else "100644"
    else:
        raise Fail(f"{full}: not a regular file or symlink")
    return {
        "sha256": hashlib.sha256(data).hexdigest(),
        "git_sha1": hashlib.sha1(
            b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest(),
        "mode": mode,
        "text": is_text(data),
    }


def git_ls_files(repo, *flags):
    out = subprocess.run(
        ["git", "-C", repo, "ls-files", *flags, "-z"],
        capture_output=True, check=True).stdout
    return {raw.decode() for raw in out.split(b"\0") if raw}


def known_build_roots(repo, extra_paths=()):
    """Directories whose target/dist/node_modules is known build
    output: the repo root ("") plus every project root, i.e. a
    directory holding a Cargo.toml/package.json that is tracked or
    unignored locally, or present in extra_paths (the baseline or
    remote-tree inventory, so deleting a manifest locally does not
    suddenly un-root its build output and flood the diff). A
    gitignored manifest is itself inventoried as text and mints no
    root, so fake/Cargo.toml cannot hide fake/target/."""
    roots = {""}
    paths = git_ls_files(repo, "--cached", "--others",
                         "--exclude-standard")
    for rel in paths | set(extra_paths):
        parts = rel.split("/")
        if parts[-1] in PROJECT_MANIFESTS:
            roots.add("/".join(parts[:-1]))
    return roots


def is_build_output(rel, roots):
    parts = rel.split("/")
    return any(comp in BUILD_OUTPUT_DIRS
               and "/".join(parts[:i]) in roots
               for i, comp in enumerate(parts[:-1]))


def ignored_text_entry(full):
    """Inventory entry for a gitignored path, or None if it is proven
    binary. Text means exactly is_text(): no NUL, valid UTF-8, whatever
    the extension or name. Detection streams in chunks and exits at
    the first NUL/invalid byte, so generated binaries and icons are
    never read or hashed whole; there is no size cap, because a cap
    would hide large text. Symlinks are always inventoried (a link
    target is small and can point the build anywhere)."""
    try:
        st = os.lstat(full)
    except FileNotFoundError:
        return None
    if stat.S_ISLNK(st.st_mode):
        data = os.fsencode(os.readlink(full))
        return {
            "sha256": hashlib.sha256(data).hexdigest(),
            "git_sha1": hashlib.sha1(
                b"blob " + str(len(data)).encode() + b"\0"
                + data).hexdigest(),
            "mode": "120000",
            "text": is_text(data),
        }
    if not stat.S_ISREG(st.st_mode):
        raise Fail(f"{full}: not a regular file or symlink")
    decoder = codecs.getincrementaldecoder("utf-8")()
    sha256 = hashlib.sha256()
    git_sha1 = hashlib.sha1(
        b"blob " + str(st.st_size).encode() + b"\0")
    total = 0
    try:
        with open(full, "rb") as fh:
            while True:
                chunk = fh.read(SCAN_CHUNK)
                if not chunk:
                    break
                if b"\0" in chunk:
                    return None  # proven binary; stop reading
                try:
                    decoder.decode(chunk)
                except UnicodeDecodeError:
                    return None  # proven binary; stop reading
                sha256.update(chunk)
                git_sha1.update(chunk)
                total += len(chunk)
    except OSError as exc:
        raise Fail(f"{full}: cannot read gitignored file to classify "
                   f"it as text or binary: {exc}")
    try:
        decoder.decode(b"", final=True)
    except UnicodeDecodeError:
        return None
    if total != st.st_size:
        raise Fail(f"{full}: changed size while being inventoried; "
                   "re-run the check")
    return {
        "sha256": sha256.hexdigest(),
        "git_sha1": git_sha1.hexdigest(),
        "mode": "100755" if st.st_mode & 0o111 else "100644",
        "text": True,
    }


def ignored_text_inventory(repo, extra_paths=()):
    """Every gitignored text file outside the known build roots, by
    hash and mode, regardless of extension or name. Proven binaries
    and build-root output are skipped; nothing else is."""
    roots = known_build_roots(repo, extra_paths)
    inv = {}
    for rel in sorted(git_ls_files(repo, "--others", "--ignored",
                                   "--exclude-standard")):
        if is_build_output(rel, roots):
            continue
        entry = ignored_text_entry(os.path.join(repo, rel))
        if entry is None:
            continue
        check_rel_path(rel)  # a newline in the name could spoof logs
        inv[rel] = entry
    return inv


def attested_ignored(repo, extra_paths=()):
    """The ignored-text set a bootstrap attests as known generated
    output, in baseline storage form, printed loudly: attesting a
    hand-written source file here would hide it, so the coordinator
    must see every path being attested."""
    inv = ignored_text_inventory(repo, extra_paths)
    if inv:
        print(f"check-push-manifest: WARNING attesting {len(inv)} "
              "gitignored text file(s) as known generated "
              "output in the baseline; a new or changed one will "
              "fail omission, these unchanged ones will not:")
        for rel in sorted(inv):
            print(f"  attested gitignored: {rel}")
    return {rel: {k: e[k] for k in ("sha256", "git_sha1", "mode")}
            for rel, e in inv.items()}


def local_inventory(repo, extra_paths=(), ignored_inv=None):
    """Every tracked/unignored file, no exemptions, plus gitignored
    text files outside the known build roots, plus baseline paths
    (so a deletion is seen even if the path left the index)."""
    paths = git_ls_files(repo, "--cached", "--others",
                         "--exclude-standard")
    if ignored_inv is None:
        ignored_inv = ignored_text_inventory(repo, extra_paths)
    paths.update(ignored_inv)
    paths.update(extra_paths)
    inv = {}
    for rel in sorted(paths):
        entry = ignored_inv.get(rel) or file_entry(
            os.path.join(repo, rel))
        if entry is not None:
            inv[rel] = entry
    return inv


def load_json(path, what):
    if not os.path.exists(path):
        raise Fail(f"no {what} at {path}; failing closed")
    try:
        with open(path) as fh:
            return json.load(fh)
    except (OSError, ValueError) as exc:
        raise Fail(f"cannot read {what} at {path}: {exc}")


def load_sync(path):
    entries = load_json(path, "sync record")
    if not isinstance(entries, list) or not entries:
        raise Fail(f"sync record at {path} is empty or not a list")
    for entry in entries:
        if not entry.get("commit_sha") or not isinstance(
                entry.get("paths"), list):
            raise Fail(f"sync record entry lacks commit_sha/paths: {entry!r}")
    return entries


def sync_index(entries, sha):
    for i, entry in enumerate(entries):
        if entry["commit_sha"] == sha:
            return i
    return None


def load_baseline(path):
    base = load_json(path, "push baseline inventory (bootstrap it first: "
                           "--bootstrap-baseline --commit SHA "
                           "--remote-tree TREE.json)")
    if base.get("version") != 2 or not base.get("commit") or not isinstance(
            base.get("inventory"), dict):
        raise Fail(f"baseline at {path} is not a v2 inventory")
    if "ignored_inventory" in base and not isinstance(
            base["ignored_inventory"], dict):
        raise Fail(f"baseline at {path} has a malformed "
                   "ignored_inventory")
    return base


def write_json_atomic(path, obj):
    tmp = path + ".tmp"
    with open(tmp, "w") as fh:
        json.dump(obj, fh, indent=1, sort_keys=True)
        fh.write("\n")
    os.replace(tmp, path)


def check_rel_path(rel):
    if (not rel or rel.startswith("/") or rel.startswith("../")
            or "/../" in rel or rel == ".." or "\n" in rel or "\0" in rel):
        raise Fail(f"unsafe manifest path: {rel!r}")


def read_manifest(path):
    """Return {path: {kind, sha256, mode}}. Plain unhashed path lists
    (the snapshot push format) are rejected: they certify nothing."""
    try:
        with open(path, "rb") as fh:
            raw = fh.read()
    except OSError as exc:
        raise Fail(f"cannot read manifest {path}: {exc}")
    if b"\0" in raw:
        raise Fail("manifest is NUL-delimited (plain paths file); generate "
                   "a hashed v2 manifest with --write-manifest")
    entries = {}
    for lineno, line in enumerate(raw.decode("utf-8").splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 3)
        kind = parts[0]
        if kind == "delete" and len(parts) == 2:
            rel, entry = parts[1], {"kind": "delete"}
        elif kind in ("push", "external") and len(parts) == 4:
            _, sha, mode, rel = parts
            if len(sha) != 64 or set(sha) - HEX:
                raise Fail(f"manifest line {lineno}: bad sha256")
            if mode not in ("100644", "100755", "120000"):
                raise Fail(f"manifest line {lineno}: bad mode {mode!r}")
            entry = {"kind": kind, "sha256": sha, "mode": mode}
        else:
            raise Fail(f"manifest line {lineno}: not a v2 entry: {line!r} "
                       "(plain paths certify nothing; use --write-manifest)")
        check_rel_path(rel)
        if rel in entries:
            raise Fail(f"manifest lists {rel} twice")
        entries[rel] = entry
    return entries


def diff_vs_baseline(local, baseline_inv):
    """{path: change} for added/changed/mode-changed/deleted."""
    diff = {}
    for rel in sorted(set(local) | set(baseline_inv)):
        cur, old = local.get(rel), baseline_inv.get(rel)
        if old is None:
            diff[rel] = "added"
        elif cur is None:
            diff[rel] = "deleted"
        elif cur["mode"] != old["mode"]:
            diff[rel] = "mode-changed"
        elif "sha256" in old and cur["sha256"] != old["sha256"]:
            diff[rel] = "changed"
        elif "git_sha1" in old and cur["git_sha1"] != old["git_sha1"]:
            diff[rel] = "changed"
    return diff


def verify(repo, manifest_path, baseline, paths_file=None):
    """Full content check. Returns (entries, diff) or raises Fail with
    every problem listed, omissions first."""
    entries = read_manifest(manifest_path)
    if paths_file:
        with open(paths_file, "rb") as fh:
            raw = fh.read()
        parts = raw.split(b"\0") if b"\0" in raw else raw.splitlines()
        plain = {p.decode().strip() for p in parts if p.strip()}
        push = {r for r, e in entries.items() if e["kind"] == "push"}
        if plain != push:
            raise Fail("paths file and manifest push entries differ: "
                       f"only in paths file {sorted(plain - push)}, "
                       f"only in manifest {sorted(push - plain)}")
    if "ignored_inventory" not in baseline:
        raise Fail("baseline predates the gitignored text "
                   "inventory, so a new gitignored text file would "
                   "be invisible; failing closed. Re-bootstrap it "
                   "for the same commit (--bootstrap-baseline "
                   "--commit SHA --remote-tree TREE.json --force), "
                   "which attests the current gitignored generated "
                   "set, then re-check")
    attested = baseline["ignored_inventory"]
    ignored_inv = ignored_text_inventory(
        repo, baseline["inventory"].keys())
    local = local_inventory(repo,
                            extra_paths=baseline["inventory"].keys(),
                            ignored_inv=ignored_inv)
    diff = diff_vs_baseline(local, baseline["inventory"])
    for rel, old in attested.items():
        if rel in baseline["inventory"]:
            continue  # tracked on the remote; the remote hash rules
        if rel not in ignored_inv:
            continue  # no longer gitignored (rule removed or force-
            # tracked): normal diff rules apply, so it can be pushed
            # and start being tracked
        cur = local.get(rel)
        if cur is None:
            diff.pop(rel, None)  # known generated output, now absent
        elif cur["mode"] == old["mode"] and (
                cur["sha256"] == old.get("sha256")
                or cur["git_sha1"] == old.get("git_sha1")):
            diff.pop(rel, None)  # unchanged attested generated output
        else:
            diff[rel] = "changed"  # regenerated or hand-edited
    problems = []

    for rel, change in sorted(diff.items()):
        if rel not in entries:
            hint = (" (gitignored text not attested in the "
                    "baseline; push it, or if it is legitimately "
                    "generated, re-bootstrap the baseline to attest "
                    "it)") if rel in ignored_inv else ""
            problems.append(f"omitted {change}: {rel}{hint}")
    for rel, entry in sorted(entries.items()):
        cur = local.get(rel)
        if entry["kind"] == "delete":
            if cur is not None:
                problems.append(f"declared delete but still present: {rel}")
            elif rel not in baseline["inventory"]:
                problems.append(f"declared delete not in baseline: {rel}")
            continue
        if cur is None:
            problems.append(f"listed but missing locally: {rel}")
            continue
        if cur["sha256"] != entry["sha256"] or cur["mode"] != entry["mode"]:
            problems.append(
                f"bytes/mode changed since manifest was written: {rel} "
                "(re-run --write-manifest and local CI)")
        if rel not in diff:
            hint = (" (attested gitignored generated output; remove "
                    "its ignore rule to start tracking it)"
                    if rel in attested
                    and rel not in baseline["inventory"] else "")
            problems.append(f"stale entry, unchanged vs remote parent "
                            f"{baseline['commit'][:12]}: {rel}{hint}")
        if entry["kind"] == "push" and not cur["text"]:
            problems.append(f"binary cannot be carried by a snapshot "
                            f"push, declare it external: {rel}")
        if entry["kind"] == "external" and cur["text"]:
            problems.append(f"text file declared external; generated or "
                            f"not, text must be pushed: {rel}")
    if problems:
        raise Fail("manifest does not carry exactly the difference from "
                   f"remote parent {baseline['commit'][:12]}:\n  "
                   + "\n  ".join(problems))
    return entries, diff


def report_ok(entries, baseline):
    push = sorted(r for r, e in entries.items() if e["kind"] == "push")
    delete = sorted(r for r, e in entries.items() if e["kind"] == "delete")
    external = sorted(r for r, e in entries.items()
                      if e["kind"] == "external")
    print(f"check-push-manifest: OK — {len(push)} pushed file(s) carry "
          f"exactly the content difference from remote parent "
          f"{baseline['commit'][:12]} (hashes and modes verified)")
    for rel in delete:
        print(f"  WARNING delete NOT carried by snapshot push, separate "
              f"agreed step required: {rel}")
    for rel in external:
        print(f"  WARNING external binary NOT carried by snapshot push, "
              f"separate step or CI regeneration required: {rel}")
    return push, delete, external


def cmd_write_manifest(args, repo):
    paths = list(args.path or [])
    if args.paths_file:
        with open(args.paths_file, "rb") as fh:
            raw = fh.read()
        parts = raw.split(b"\0") if b"\0" in raw else raw.splitlines()
        paths += [p.decode().strip() for p in parts if p.strip()]
    lines = [MANIFEST_HEADER]
    seen = set()
    for kind, group in (("push", paths), ("delete", args.delete or []),
                        ("external", args.external or [])):
        for rel in group:
            check_rel_path(rel)
            if rel in seen:
                raise Fail(f"path listed twice: {rel}")
            seen.add(rel)
            entry = file_entry(os.path.join(repo, rel))
            if kind == "delete":
                if entry is not None:
                    raise Fail(f"--delete {rel}: file still exists locally")
                lines.append(f"delete {rel}")
                continue
            if entry is None:
                raise Fail(f"{rel}: no such file locally")
            if kind == "push" and not entry["text"]:
                raise Fail(f"{rel}: binary; snapshot pushes carry text "
                           "only — use --external and a separate step")
            if kind == "external" and entry["text"]:
                raise Fail(f"{rel}: text file; it must be pushed, not "
                           "declared external")
            lines.append(f"{kind} {entry['sha256']} {entry['mode']} {rel}")
    if not args.out:
        raise Fail("--write-manifest requires --out MANIFEST")
    with open(args.out, "w") as fh:
        fh.write("\n".join(lines) + "\n")
    print(f"check-push-manifest: wrote {len(lines) - 1} entries to "
          f"{args.out}")
    return 0


def inventory_from_remote_tree(path):
    tree = load_json(path, "remote tree")
    if tree.get("truncated"):
        raise Fail("remote tree response is truncated; inventory would "
                   "be incomplete, refusing")
    inv = {}
    for item in tree.get("tree", []):
        if item.get("type") == "tree":
            continue
        if item.get("type") != "blob":
            raise Fail(f"remote tree entry is not a blob: {item!r}")
        check_rel_path(item["path"])
        inv[item["path"]] = {"git_sha1": item["sha"],
                              "mode": item["mode"]}
    if not inv:
        raise Fail("remote tree contains no blobs")
    return inv, tree.get("sha")


def cmd_bootstrap(args, repo, baseline_path, sync_path):
    if not args.commit:
        raise Fail("--bootstrap-baseline requires --commit SHA")
    entries = load_sync(sync_path)
    if sync_index(entries, args.commit) is None:
        raise Fail(f"commit {args.commit} is not in the sync record; "
                   "refusing to baseline an unverified remote parent")
    if os.path.exists(baseline_path) and not args.force:
        raise Fail(f"baseline already exists at {baseline_path}; "
                   "pass --force to rebuild it")
    if args.remote_tree:
        inv, tree_sha = inventory_from_remote_tree(args.remote_tree)
        ignored = attested_ignored(repo, inv.keys())
        source = f"github recursive tree {tree_sha}"
    elif args.from_local_tree:
        if not args.confirm_local_equals_remote:
            raise Fail("--from-local-tree trusts the local tree to equal "
                       "the remote at that commit; pass "
                       "--confirm-local-equals-remote only immediately "
                       "after a green push with no further edits, or "
                       "prefer --remote-tree")
        ignored = attested_ignored(repo)
        inv = {rel: {k: e[k] for k in ("sha256", "git_sha1", "mode")}
               for rel, e in local_inventory(repo).items()
               if rel not in ignored}
        source = "local tree (coordinator-confirmed equal to remote)"
    else:
        raise Fail("--bootstrap-baseline requires --remote-tree FILE "
                   "(preferred) or --from-local-tree")
    write_json_atomic(baseline_path, {
        "version": 2, "commit": args.commit, "source": source,
        "inventory": inv, "ignored_inventory": ignored,
        "applied": []})
    print(f"check-push-manifest: baseline inventory for "
          f"{args.commit[:12]} written to {baseline_path} "
          f"({len(inv)} files, source: {source})")
    return 0


def cmd_apply(args, repo, baseline_path, sync_path):
    if not args.commit:
        raise Fail("--apply-manifest requires --commit SHA (the landed "
                   "snapshot commit)")
    baseline = load_baseline(baseline_path)
    entries, _ = verify(repo, args.manifest, baseline)
    sync = load_sync(sync_path)
    base_i = sync_index(sync, baseline["commit"])
    new_i = sync_index(sync, args.commit)
    if base_i is None:
        raise Fail("baseline commit is not in the sync record")
    if new_i is None:
        raise Fail(f"commit {args.commit} is not in the sync record; "
                   "an entry claiming these paths without a recorded "
                   "landing proves nothing about the remote")
    if new_i != base_i + 1:
        raise Fail(f"stacked bundles apply in sync order: baseline is at "
                   f"{baseline['commit'][:12]}, next sync entry is "
                   f"{sync[base_i + 1]['commit_sha'][:12] if base_i + 1 < len(sync) else '(none)'}, "
                   f"not {args.commit[:12]}")
    push = sorted(r for r, e in entries.items() if e["kind"] == "push")
    recorded = sorted(sync[new_i]["paths"])
    if push != recorded:
        raise Fail("manifest push paths do not match the sync record "
                   f"entry for {args.commit[:12]}: only in manifest "
                   f"{sorted(set(push) - set(recorded))}, only in sync "
                   f"record {sorted(set(recorded) - set(push))}")
    separate = [r for r, e in entries.items() if e["kind"] != "push"]
    if separate and not args.confirm_separate_steps:
        raise Fail("manifest declares delete/external entries "
                   f"{sorted(separate)} which a snapshot cannot carry; "
                   "apply only after those separate steps are done on "
                   "the remote, with --confirm-separate-steps")
    inv = dict(baseline["inventory"])
    local = local_inventory(repo, extra_paths=baseline["inventory"].keys())
    for rel, entry in entries.items():
        if entry["kind"] == "delete":
            inv.pop(rel, None)
        else:
            cur = local[rel]
            inv[rel] = {k: cur[k] for k in ("sha256", "git_sha1", "mode")}
    baseline["inventory"] = inv
    # Pushed paths are remote-tracked now, deleted/absent attested
    # generated paths are gone; the rest stay attested unchanged
    # (verify has already refused any new/changed one not carried).
    baseline["ignored_inventory"] = {
        rel: old for rel, old in baseline["ignored_inventory"].items()
        if rel in local and rel not in entries}
    baseline["commit"] = args.commit
    baseline.setdefault("applied", []).append(
        {"commit": args.commit, "paths": push, "at": int(time.time())})
    write_json_atomic(baseline_path, baseline)
    print(f"check-push-manifest: baseline advanced to remote parent "
          f"{args.commit[:12]} ({len(push)} pushed file(s) applied)")
    return 0


def cmd_advance(args, repo, baseline_path, marker_path, sync_path):
    missing = [name for name, val in (
        ("--commit", args.commit), ("--ci-run-id", args.ci_run_id),
        ("--ci-job-id", args.ci_job_id),
        ("--artefact-id", args.artefact_id),
        ("--artefact-head-sha", args.artefact_head_sha),
        ("--conclusion", args.conclusion)) if not val]
    if missing:
        raise Fail("marker advances only on verified green; missing "
                   "evidence arguments: " + ", ".join(missing))
    if args.conclusion != "success":
        raise Fail(f"CI conclusion is {args.conclusion!r}, not success; "
                   "marker not advanced")
    if args.artefact_head_sha != args.commit:
        raise Fail(f"artefact head {args.artefact_head_sha} does not "
                   f"match commit {args.commit}; marker not advanced")
    sync = load_sync(sync_path)
    new_i = sync_index(sync, args.commit)
    if new_i is None:
        raise Fail(f"commit {args.commit} is not in the sync record; "
                   "marker not advanced")
    if os.path.exists(marker_path):
        marker = load_json(marker_path, "CI-green marker")
        old_i = sync_index(sync, marker.get("commit", ""))
        if old_i is not None and new_i < old_i:
            raise Fail(f"refusing to move the green marker backwards "
                       f"from {marker['commit'][:12]} to "
                       f"{args.commit[:12]}")
    baseline = None
    if os.path.exists(baseline_path):
        baseline = load_baseline(baseline_path)
    if (baseline is None or baseline["commit"] != args.commit
            or "ignored_inventory" not in baseline):
        if not args.remote_tree:
            raise Fail("baseline inventory is not at "
                       f"{args.commit[:12]} with a gitignored "
                       "text attestation; apply the landed "
                       "manifests in sync order first, or pass "
                       "--remote-tree TREE.json for that commit to "
                       "rebuild it exactly")
        inv, tree_sha = inventory_from_remote_tree(args.remote_tree)
        baseline = {"version": 2, "commit": args.commit,
                    "source": f"github recursive tree {tree_sha}",
                    "inventory": inv,
                    "ignored_inventory": attested_ignored(repo, inv.keys()),
                    "applied": []}
        write_json_atomic(baseline_path, baseline)
    write_json_atomic(marker_path, {
        "commit": args.commit,
        "epoch": int(time.time()),
        "ci": {"run_id": args.ci_run_id, "job_id": args.ci_job_id,
               "artefact_id": args.artefact_id,
               "artefact_head_sha": args.artefact_head_sha,
               "conclusion": args.conclusion},
        "note": "Advanced by check-push-manifest.py --advance-marker "
                "against the recorded CI evidence. Epoch is audit "
                "metadata only; the checker never compares mtimes."})
    print(f"check-push-manifest: CI-green marker advanced to "
          f"{args.commit[:12]} (run {args.ci_run_id}, job "
          f"{args.ci_job_id}, artefact {args.artefact_id})")
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(
        description="Content-inventory push manifest gate (see module "
                    "docstring). No mtime/epoch overrides exist.")
    ap.add_argument("--repo", default=".")
    ap.add_argument("--manifest")
    ap.add_argument("--paths-file",
                    help="plain snapshot paths file to cross-check "
                         "against the manifest push entries")
    ap.add_argument("--baseline", help="default: <repo>.push-baseline.json "
                                       "beside the repo")
    ap.add_argument("--marker", help="default: <repo>.ci-green.json")
    ap.add_argument("--sync-record",
                    help="default: <repo>.github-snapshot-sync.json")
    ap.add_argument("--write-manifest", action="store_true")
    ap.add_argument("--out")
    ap.add_argument("--path", action="append",
                    help="push path for --write-manifest (repeatable)")
    ap.add_argument("--delete", action="append",
                    help="deleted path for --write-manifest (repeatable)")
    ap.add_argument("--external", action="append",
                    help="binary path for --write-manifest (repeatable)")
    ap.add_argument("--apply-manifest", action="store_true",
                    help="with --manifest and --commit: advance the "
                         "baseline to that landed snapshot")
    ap.add_argument("--bootstrap-baseline", action="store_true")
    ap.add_argument("--remote-tree")
    ap.add_argument("--from-local-tree", action="store_true")
    ap.add_argument("--confirm-local-equals-remote", action="store_true")
    ap.add_argument("--force", action="store_true")
    ap.add_argument("--confirm-separate-steps", action="store_true")
    ap.add_argument("--advance-marker", action="store_true")
    ap.add_argument("--commit")
    ap.add_argument("--ci-run-id")
    ap.add_argument("--ci-job-id")
    ap.add_argument("--artefact-id")
    ap.add_argument("--artefact-head-sha")
    ap.add_argument("--conclusion")
    args = ap.parse_args(argv)

    repo = os.path.abspath(args.repo)
    baseline_path = args.baseline or sibling(repo, ".push-baseline.json")
    marker_path = args.marker or sibling(repo, ".ci-green.json")
    sync_path = args.sync_record or sibling(
        repo, ".github-snapshot-sync.json")
    try:
        if args.write_manifest:
            return cmd_write_manifest(args, repo)
        if args.bootstrap_baseline:
            return cmd_bootstrap(args, repo, baseline_path, sync_path)
        if args.advance_marker:
            return cmd_advance(args, repo, baseline_path, marker_path,
                               sync_path)
        if not args.manifest:
            raise Fail("--manifest MANIFEST is required (or a mode flag: "
                       "--write-manifest / --bootstrap-baseline / "
                       "--apply-manifest / --advance-marker)")
        if args.apply_manifest:
            return cmd_apply(args, repo, baseline_path, sync_path)
        baseline = load_baseline(baseline_path)
        if not os.path.exists(marker_path):
            raise Fail(f"no CI-green marker at {marker_path}; failing "
                       "closed (advance it only via --advance-marker "
                       "on verified green)")
        entries, _ = verify(repo, args.manifest, baseline,
                            paths_file=args.paths_file)
        report_ok(entries, baseline)
        return 0
    except Fail as exc:
        print(f"check-push-manifest: FAIL — {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
