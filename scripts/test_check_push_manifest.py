#!/usr/bin/env python3
"""Regression tests for check-push-manifest.py (round-3 audit H4).

Every row of the audit's CI manifest gate table is replayed against a
fixture repo: the 21-vs-25 omission, retry after recording the red
push, repair bundle, second edit to a previously recorded path,
deletions/renames, mtime games and clock skew, path/suffix exemptions,
generated text, gitignored new source files, gitignored text outside
the old extension allowlist / under build-output names at depth,
stacked bundles, marker
advancement on evidence, and
the exploratory opt-out / inherited environment guard in local-ci.sh.

Run: python3 scripts/test_check_push_manifest.py
"""
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
CHECKER = os.path.join(HERE, "check-push-manifest.py")
LOCAL_CI = os.path.expanduser(
    "~/workspace/tools/windows-packaging/local-ci.sh")
GREEN = "a" * 40
RED = "b" * 40
REPAIR = "c" * 40
NEXT = "d" * 40


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = self.tmp.name
        self.repo = os.path.join(self.root, "repo")
        os.makedirs(self.repo)
        subprocess.run(["git", "init", "-q", self.repo], check=True)
        self.sync = []
        self.write_sync()
        self.write_marker(GREEN)

    def tearDown(self):
        self.tmp.cleanup()

    # -- helpers ------------------------------------------------------
    def write(self, rel, content):
        full = os.path.join(self.repo, rel)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        mode = "wb" if isinstance(content, bytes) else "w"
        with open(full, mode) as fh:
            fh.write(content)

    def write_sync(self):
        with open(os.path.join(
                self.root, "repo.github-snapshot-sync.json"),
                "w") as fh:
            json.dump(self.sync, fh)

    def record_push(self, sha, paths):
        self.sync.append({"commit_sha": sha, "paths": list(paths)})
        self.write_sync()

    def write_marker(self, sha):
        with open(os.path.join(self.root, "repo.ci-green.json"),
                  "w") as fh:
            json.dump({"commit": sha, "epoch": 1}, fh)

    def run_checker(self, *argv):
        return subprocess.run(
            [sys.executable, CHECKER, "--repo", self.repo, *argv],
            capture_output=True, text=True)

    def bootstrap(self, sha=GREEN):
        if not self.sync:
            self.record_push(sha, [])
        r = self.run_checker("--bootstrap-baseline", "--commit", sha,
                             "--from-local-tree",
                             "--confirm-local-equals-remote")
        self.assertEqual(r.returncode, 0, r.stderr)
        return r

    def manifest(self, name="manifest.txt", push=(), delete=(),
                 external=()):
        out = os.path.join(self.root, name)
        argv = ["--write-manifest", "--out", out]
        for rel in push:
            argv += ["--path", rel]
        for rel in delete:
            argv += ["--delete", rel]
        for rel in external:
            argv += ["--external", rel]
        r = self.run_checker(*argv)
        self.assertEqual(r.returncode, 0, r.stderr)
        return out

    def check(self, manifest):
        return self.run_checker("--manifest", manifest)

    def apply(self, manifest, sha, *extra):
        return self.run_checker("--apply-manifest", "--manifest",
                                manifest, "--commit", sha, *extra)


class TestOriginalIncident(Fixture):
    """21 names against 25 edits fails listing exactly the 4; the
    repair 5 passes once the 21 are applied as the remote parent."""

    FOUR = ["crates/sc-streamdeck/src/demo.rs",
            "crates/sc-streamdeck/src/life.rs",
            "crates/sc-streamdeck/src/tick.rs",
            "deckview/tests/save_state.js"]

    def setUp(self):
        super().setUp()
        self.twenty_one = [f"src/file{i:02d}.rs" for i in range(21)]
        for rel in self.twenty_one + self.FOUR:
            self.write(rel, "old\n")
        self.bootstrap()
        for rel in self.twenty_one + self.FOUR:
            self.write(rel, "new\n")

    def test_21_vs_25_fails_listing_exactly_four(self):
        m = self.manifest(push=self.twenty_one)
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        for rel in self.FOUR:
            self.assertIn(f"omitted changed: {rel}", r.stderr)
        self.assertEqual(r.stderr.count("omitted"), 4, r.stderr)

    def test_retry_21_after_recording_red_still_fails(self):
        m = self.manifest(push=self.twenty_one)
        self.record_push(RED, self.twenty_one)
        r = self.apply(m, RED)
        self.assertEqual(r.returncode, 1)  # incomplete vs green parent
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertEqual(r.stderr.count("omitted"), 4, r.stderr)

    def test_repair_five_passes_after_applying_21(self):
        # The 21 land (red CI), baseline advances to that exact parent,
        # then the repair bundle (4 omitted + checker) passes.
        # Applying an incomplete-vs-green manifest is refused, so model
        # the historical landing by baselining at RED via remote tree
        # is overkill: instead push all 25 in two stacks from green.
        # Stack 1 = 21 of the 25 cannot apply while 4 differ... so the
        # coordinator's correct recovery is one 25-file bundle, or
        # bootstrap the baseline at RED from the remote tree. Replay
        # the latter, which is the documented recovery path.
        self.record_push(RED, self.twenty_one)
        tree = {"sha": "tree1", "truncated": False, "tree": []}
        for rel in self.twenty_one + self.FOUR:
            content = b"new\n" if rel in self.twenty_one else b"old\n"
            blob = hashlib.sha1(b"blob %d\0" % len(content)
                                + content).hexdigest()
            tree["tree"].append({"path": rel, "mode": "100644",
                                 "type": "blob", "sha": blob})
        tree_path = os.path.join(self.root, "tree.json")
        with open(tree_path, "w") as fh:
            json.dump(tree, fh)
        r = self.run_checker("--bootstrap-baseline", "--commit", RED,
                             "--remote-tree", tree_path, "--force")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.write("scripts/check-push-manifest.py", "# checker\n")
        repair = self.FOUR + ["scripts/check-push-manifest.py"]
        m = self.manifest("repair.txt", push=repair)
        r = self.check(m)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.record_push(REPAIR, repair)
        r = self.apply(m, REPAIR)
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_second_edit_after_failed_push_is_not_exempt(self):
        # All 25 land and apply; then a path from that recorded bundle
        # is edited again and only an unrelated file is submitted.
        all25 = self.twenty_one + self.FOUR
        m = self.manifest(push=all25)
        self.record_push(RED, all25)
        self.assertEqual(self.apply(m, RED).returncode, 0)
        self.write(self.twenty_one[0], "edited again\n")
        self.write("src/other.rs", "x\n")
        m2 = self.manifest("m2.txt", push=["src/other.rs"])
        r = self.check(m2)
        self.assertEqual(r.returncode, 1)
        self.assertIn(f"omitted changed: {self.twenty_one[0]}", r.stderr)


class TestInventory(Fixture):
    def setUp(self):
        super().setUp()
        self.write("src/main.rs", "fn main() {}\n")
        self.write("README.md", "hi\n")
        self.bootstrap()

    def test_new_file_omitted_then_second_check_catches(self):
        m = self.manifest(push=[])
        self.assertEqual(self.check(m).returncode, 0)
        self.write("tests.js", "x\n")  # added after first pass
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted added: tests.js", r.stderr)

    def test_deleted_tracked_file_fails(self):
        os.remove(os.path.join(self.repo, "README.md"))
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted deleted: README.md", r.stderr)
        m = self.manifest("d.txt", delete=["README.md"])
        r = self.check(m)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("WARNING delete NOT carried", r.stdout)

    def test_rename_destination_only_fails(self):
        os.rename(os.path.join(self.repo, "README.md"),
                  os.path.join(self.repo, "GUIDE.md"))
        m = self.manifest(push=["GUIDE.md"])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted deleted: README.md", r.stderr)
        m = self.manifest("r.txt", push=["GUIDE.md"],
                          delete=["README.md"])
        self.assertEqual(self.check(m).returncode, 0)

    def test_declared_delete_still_present_fails(self):
        m = os.path.join(self.root, "bad.txt")
        with open(m, "w") as fh:
            fh.write("delete README.md\n")
        self.assertEqual(self.check(m).returncode, 1)

    def test_mtime_games_and_clock_skew(self):
        self.write("src/main.rs", "changed\n")
        old = 1_000_000  # retained copy time / skewed clock
        os.utime(os.path.join(self.repo, "src/main.rs"), (old, old))
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted changed: src/main.rs", r.stderr)
        # A future mtime on unchanged bytes flags nothing.
        self.write("src/main.rs", "fn main() {}\n")
        future = 4_000_000_000
        os.utime(os.path.join(self.repo, "src/main.rs"),
                 (future, future))
        self.assertEqual(self.check(m).returncode, 0)

    def test_no_path_or_suffix_exemptions(self):
        for rel in ("deckview/assets/data.json",
                    "com.example.sdPlugin/imgs/icon.svg",
                    "notes.bin",
                    "dist/generated.txt",
                    "target/notes.txt"):
            self.write(rel, "text payload\n")
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        for rel in ("deckview/assets/data.json",
                    "com.example.sdPlugin/imgs/icon.svg", "notes.bin",
                    "dist/generated.txt", "target/notes.txt"):
            self.assertIn(rel, r.stderr)

    def test_generated_text_must_be_pushed_not_external(self):
        self.write("bundle/generated.json", "{}\n")
        r = self.run_checker("--write-manifest", "--out",
                             os.path.join(self.root, "x.txt"),
                             "--external", "bundle/generated.json")
        self.assertEqual(r.returncode, 1)
        self.assertIn("must be pushed", r.stderr)
        m = self.manifest(push=["bundle/generated.json"])
        self.assertEqual(self.check(m).returncode, 0)
        # Regenerated during CI with different bytes: recheck fails.
        self.write("bundle/generated.json", "{\"v\":2}\n")
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("changed since manifest", r.stderr)

    def test_binary_needs_external_declaration(self):
        self.write("imgs/icon.png", b"\x89PNG\x00\x01")
        r = self.run_checker("--write-manifest", "--out",
                             os.path.join(self.root, "x.txt"),
                             "--path", "imgs/icon.png")
        self.assertEqual(r.returncode, 1)
        m = self.manifest(push=[])
        self.assertEqual(self.check(m).returncode, 1)  # omitted binary
        m = self.manifest("b.txt", external=["imgs/icon.png"])
        r = self.check(m)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("WARNING external binary", r.stdout)
        self.write("imgs/icon.png", b"\x89PNG\x00\x02")
        self.assertEqual(self.check(m).returncode, 1)  # hash moved

    def test_listed_bytes_changed_during_generation_fails(self):
        self.write("src/main.rs", "v2\n")
        m = self.manifest(push=["src/main.rs"])
        self.assertEqual(self.check(m).returncode, 0)
        self.write("src/main.rs", "v3\n")
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("changed since manifest", r.stderr)

    def test_mode_change_is_inventoried(self):
        os.chmod(os.path.join(self.repo, "src/main.rs"), 0o755)
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted mode-changed: src/main.rs", r.stderr)
        m = self.manifest("mode.txt", push=["src/main.rs"])
        self.assertEqual(self.check(m).returncode, 0)

    def test_stale_entry_unchanged_vs_parent_fails(self):
        m = self.manifest(push=["README.md"])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("stale entry", r.stderr)

    def test_plain_paths_manifest_rejected(self):
        m = os.path.join(self.root, "plain.txt")
        with open(m, "w") as fh:
            fh.write("README.md\n")
        self.assertEqual(self.check(m).returncode, 1)
        with open(m, "wb") as fh:
            fh.write(b"README.md\0")
        self.assertEqual(self.check(m).returncode, 1)

    def test_epoch_override_does_not_exist(self):
        m = self.manifest(push=[])
        r = self.run_checker("--manifest", m, "--since-epoch",
                             "9999999999")
        self.assertNotEqual(r.returncode, 0)

    def test_paths_file_cross_check(self):
        self.write("README.md", "v2\n")
        m = self.manifest(push=["README.md"])
        paths = os.path.join(self.root, "paths.txt")
        with open(paths, "wb") as fh:
            fh.write(b"README.md\0src/main.rs\0")
        r = self.run_checker("--manifest", m, "--paths-file", paths)
        self.assertEqual(r.returncode, 1)
        with open(paths, "wb") as fh:
            fh.write(b"README.md\0")
        r = self.run_checker("--manifest", m, "--paths-file", paths)
        self.assertEqual(r.returncode, 0, r.stderr)


class TestIgnoredSource(Fixture):
    """Round-3 H4 residual: a new gitignored source file was invisible
    to the inventory, so local CI could test bytes the snapshot never
    carried. Known generated output attested at bootstrap must not
    flood a normal bundle."""

    def setUp(self):
        super().setUp()
        self.write("src/main.rs", "fn main() {}\n")
        self.write(".gitignore",
                   "generated/\n*.gen.js\nsecret.rs\nignored.md\n"
                   "ignored.py\nignored.toml\nignored.json\n"
                   "ignored.html\nignored.yml\nignored.sh\n"
                   "Makefile\n*.png\n*.exe\ntarget/\ndist/\n"
                   "node_modules/\n__pycache__/\n")
        # Known generated output present at bootstrap: attested.
        self.write("generated/fields.gen.js", "// generated\n")
        self.write("generated/notes.md", "generated\n")
        self.bootstrap()

    def test_attested_generated_and_binary_flood_pass(self):
        # Unchanged attested generated text, plus a flood of gitignored
        # binaries/icons and build-output source: none may break an
        # otherwise exact (empty) bundle.
        for i in range(30):
            self.write(f"imgs/icon{i}.png", b"\x89PNG\x00\x01")
            self.write(f"target/debug/build{i}.rs", "generated\n")
            self.write(f"dist/bundle{i}.js", "generated\n")
            self.write(f"node_modules/pkg{i}/index.js", "x\n")
            self.write(f"__pycache__/mod{i}.pyc", b"\x00\x01")
        self.write("plugin.exe", b"MZ\x00\x01")
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_new_ignored_source_fails_omission_then_push_passes(self):
        self.write("src/secret.rs", "pub fn hidden() {}\n")
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted added: src/secret.rs", r.stderr)
        self.assertIn("gitignored text", r.stderr)
        # Pushing it carries it; after applying, a second edit is
        # flagged like any tracked file (never exempt afterwards).
        m = self.manifest("push.txt", push=["src/secret.rs"])
        self.assertEqual(self.check(m).returncode, 0)
        self.record_push(RED, ["src/secret.rs"])
        self.assertEqual(self.apply(m, RED).returncode, 0)
        self.write("src/secret.rs", "pub fn hidden2() {}\n")
        m2 = self.manifest("m2.txt", push=[])
        r = self.check(m2)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted changed: src/secret.rs", r.stderr)

    def test_new_ignored_source_extensions_all_fail(self):
        names = ["ignored.md", "ignored.py", "ignored.toml",
                 "ignored.json", "ignored.html", "ignored.yml",
                 "ignored.sh", "Makefile", "generated/new_module.rs",
                 "generated/extra.gen.js"]
        for rel in names:
            self.write(rel, "new source\n")
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        for rel in names:
            self.assertIn(f"omitted added: {rel}", r.stderr)
        self.assertEqual(r.stderr.count("omitted"), len(names),
                         r.stderr)

    def test_changed_attested_generated_fails_until_pushed(self):
        self.write("generated/fields.gen.js", "// regenerated v2\n")
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted changed: generated/fields.gen.js",
                      r.stderr)
        m = self.manifest("g.txt", push=["generated/fields.gen.js"])
        self.assertEqual(self.check(m).returncode, 0)

    def test_deleted_attested_generated_passes(self):
        os.remove(os.path.join(self.repo, "generated/notes.md"))
        m = self.manifest(push=[])
        self.assertEqual(self.check(m).returncode, 0)

    def test_attested_generated_push_is_stale_until_unignored(self):
        m = self.manifest(push=["generated/notes.md"])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("stale entry", r.stderr)
        self.assertIn("remove its ignore rule", r.stderr)

    def test_unignoring_attested_generated_makes_it_pushable(self):
        with open(os.path.join(self.repo, ".gitignore")) as fh:
            rules = fh.read().replace("generated/\n", "")
        self.write(".gitignore", rules)
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted added: generated/notes.md", r.stderr)
        m = self.manifest("u.txt",
                          push=[".gitignore", "generated/notes.md"])
        self.assertEqual(self.check(m).returncode, 0)

    def test_force_tracked_attested_generated_makes_it_pushable(self):
        subprocess.run(["git", "-C", self.repo, "add", "-f",
                        "generated/notes.md"], check=True)
        m = self.manifest(push=["generated/notes.md"])
        self.assertEqual(self.check(m).returncode, 0)

    def test_ignored_source_cannot_hide_behind_external(self):
        self.write("src/secret.rs", "pub fn hidden() {}\n")
        r = self.run_checker("--write-manifest", "--out",
                             os.path.join(self.root, "x.txt"),
                             "--external", "src/secret.rs")
        self.assertEqual(r.returncode, 1)
        self.assertIn("must be pushed", r.stderr)

    def test_legacy_baseline_without_ignored_inventory_fails_closed(self):
        path = os.path.join(self.root, "repo.push-baseline.json")
        with open(path) as fh:
            baseline = json.load(fh)
        del baseline["ignored_inventory"]
        with open(path, "w") as fh:
            json.dump(baseline, fh)
        self.write("src/secret.rs", "pub fn hidden() {}\n")
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("predates the gitignored", r.stderr)
        self.assertIn("Re-bootstrap", r.stderr)


class TestIgnoredTextAnyExtension(Fixture):
    """Medium residual: gitignored text outside the old extension
    allowlist, or under a build-output-named component at any depth,
    was invisible. Every gitignored text file outside the known build
    roots (target/dist/node_modules directly under the repo root or a
    project root) is inventoried, whatever its name; proven binaries
    still do not flood the bundle."""

    EXAMPLES = ["src/target/mod.rs", "src/dist/mod.rs",
                "src/node_modules/pkg/index.js", "scripts/helper",
                ".cargo/config", "src/icon.svg", "data.csv",
                "shader.wgsl", "empty.wgsl",
                "scripts/__pycache__/mod.py"]

    def setUp(self):
        super().setUp()
        self.write("src/main.rs", "fn main() {}\n")
        # Real project roots, present (unignored) before bootstrap.
        self.write("crates/foo/Cargo.toml", "[package]\n")
        self.write("crates/foo/src/lib.rs", "pub fn f() {}\n")
        self.write("web/package.json", "{}\n")
        self.write(".gitignore",
                   "target/\ndist/\nnode_modules/\n__pycache__/\n"
                   "generated/\nscripts/helper\n.cargo/\n*.svg\n"
                   "*.csv\n*.wgsl\n*.png\n*.bin\n*.pyc\n"
                   "fake/Cargo.toml\nfake/package.json\n"
                   "ignored-link\n")
        # Known generated text outside the old allowlist, attested.
        self.write("generated/icon.svg", "<svg/>\n")
        r = self.bootstrap()
        self.assertIn("attesting 1 gitignored text", r.stdout)
        self.assertIn("attested gitignored: generated/icon.svg",
                      r.stdout)

    def test_attested_generated_svg_passes_then_change_fails(self):
        m = self.manifest(push=[])
        self.assertEqual(self.check(m).returncode, 0)
        self.write("generated/icon.svg", "<svg v2/>\n")
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted changed: generated/icon.svg", r.stderr)

    def test_every_example_is_inventoried_then_push_passes(self):
        for rel in self.EXAMPLES:
            self.write(rel, "" if rel == "empty.wgsl"
                       else "hidden text\n")
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        for rel in self.EXAMPLES:
            self.assertIn(f"omitted added: {rel}", r.stderr)
        self.assertEqual(r.stderr.count("omitted"),
                         len(self.EXAMPLES), r.stderr)
        m = self.manifest("push.txt", push=self.EXAMPLES)
        self.assertEqual(self.check(m).returncode, 0)

    def test_known_build_roots_still_pass(self):
        # Repo root and project roots (crate / package) only.
        for rel in ("target/debug/build.rs", "dist/bundle.js",
                    "node_modules/pkg/index.js",
                    "crates/foo/target/debug/build.rs",
                    "crates/foo/dist/bundle.js",
                    "web/node_modules/pkg/index.js",
                    "web/dist/bundle.js", "web/target/notes.txt"):
            self.write(rel, "generated\n")
        m = self.manifest(push=[])
        self.assertEqual(self.check(m).returncode, 0)

    def test_gitignored_manifest_mints_no_build_root(self):
        # A hidden Cargo.toml/package.json is itself inventoried and
        # cannot exempt the build-output directory beside it.
        self.write("fake/Cargo.toml", "[package]\n")
        self.write("fake/target/mod.rs", "hidden\n")
        self.write("fake/package.json", "{}\n")
        self.write("fake/node_modules/pkg/index.js", "hidden\n")
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        for rel in ("fake/Cargo.toml", "fake/target/mod.rs",
                    "fake/package.json",
                    "fake/node_modules/pkg/index.js"):
            self.assertIn(f"omitted added: {rel}", r.stderr)
        self.assertEqual(r.stderr.count("omitted"), 4, r.stderr)

    def test_deleted_project_manifest_does_not_flood_target(self):
        # The baseline still knows crates/foo is a project root, so
        # deleting its Cargo.toml reports that deletion alone, not
        # every text file under crates/foo/target/.
        self.write("crates/foo/target/debug/build.rs", "generated\n")
        os.remove(os.path.join(self.repo, "crates/foo/Cargo.toml"))
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted deleted: crates/foo/Cargo.toml",
                      r.stderr)
        self.assertEqual(r.stderr.count("omitted"), 1, r.stderr)

    def test_binary_flood_outside_build_roots_passes(self):
        # Proven binary by NUL or invalid UTF-8, any extension or
        # none, including invalid bytes after a long text prefix and
        # a large binary: none is inventoried, none breaks the bundle.
        for i in range(30):
            self.write(f"imgs/icon{i}.png", b"\x89PNG\x00\x01")
            self.write(f"blob{i}.bin", b"\x00\xff" * 100)
        self.write("scripts/helper", b"\x7fELF\x00\x01")
        self.write("late.bin", b"a" * 200000 + b"\xff")
        self.write("big.bin", b"\x00" + b"b" * 2000000)
        self.write("scripts/__pycache__/mod.pyc", b"\x00\x01")
        m = self.manifest(push=[])
        self.assertEqual(self.check(m).returncode, 0)

    def test_large_text_and_chunk_boundary_utf8_inventoried(self):
        # No size cap hides large text; a multibyte character split
        # across the scan chunk boundary is still text.
        self.write("big.csv", b"a" * 65535 + "é".encode()
                   + b"b" * 200000 + b"\n")
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted added: big.csv", r.stderr)
        m = self.manifest("push.txt", push=["big.csv"])
        self.assertEqual(self.check(m).returncode, 0)

    def test_ignored_symlink_is_inventoried(self):
        os.symlink("src/main.rs", os.path.join(self.repo,
                                               "ignored-link"))
        m = self.manifest(push=[])
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted added: ignored-link", r.stderr)


class TestStackedBundles(Fixture):
    def setUp(self):
        super().setUp()
        self.write("a.txt", "a1\n")
        self.write("b.txt", "b1\n")
        self.bootstrap()

    def test_second_bundle_without_recording_first_fails(self):
        self.write("a.txt", "a2\n")
        self.write("b.txt", "b2\n")
        m = self.manifest(push=["b.txt"])  # a.txt change uncovered
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("omitted changed: a.txt", r.stderr)

    def test_apply_requires_recorded_landing_and_order(self):
        self.write("a.txt", "a2\n")
        m1 = self.manifest("m1.txt", push=["a.txt"])
        # No sync entry yet: an entry claiming the paths is not proof.
        self.assertEqual(self.apply(m1, RED).returncode, 1)
        self.record_push(RED, ["a.txt"])
        self.record_push(REPAIR, ["b.txt"])
        # Out of order: REPAIR before RED applied.
        self.assertEqual(self.apply(m1, REPAIR).returncode, 1)
        self.assertEqual(self.apply(m1, RED).returncode, 0)
        self.write("b.txt", "b2\n")
        m2 = self.manifest("m2.txt", push=["b.txt"])
        self.assertEqual(self.check(m2).returncode, 0)
        self.assertEqual(self.apply(m2, REPAIR).returncode, 0)

    def test_apply_paths_mismatch_vs_sync_refused(self):
        self.write("a.txt", "a2\n")
        m = self.manifest(push=["a.txt"])
        self.record_push(RED, ["a.txt", "b.txt"])
        r = self.apply(m, RED)
        self.assertEqual(r.returncode, 1)
        self.assertIn("do not match the sync record", r.stderr)

    def test_apply_delete_external_needs_confirmation(self):
        os.remove(os.path.join(self.repo, "b.txt"))
        m = self.manifest(delete=["b.txt"])
        self.record_push(RED, [])
        self.assertEqual(self.apply(m, RED).returncode, 1)
        r = self.apply(m, RED, "--confirm-separate-steps")
        self.assertEqual(r.returncode, 0, r.stderr)


class TestMarkerAdvance(Fixture):
    def setUp(self):
        super().setUp()
        self.write("a.txt", "a1\n")
        self.bootstrap()
        self.write("a.txt", "a2\n")
        m = self.manifest(push=["a.txt"])
        self.record_push(RED, ["a.txt"])
        self.assertEqual(self.apply(m, RED).returncode, 0)

    def advance(self, sha=RED, head=None, conclusion="success",
                extra=()):
        return self.run_checker(
            "--advance-marker", "--commit", sha, "--ci-run-id", "26",
            "--ci-job-id", "160632822123", "--artefact-id", "17915319602",
            "--artefact-head-sha", head or sha,
            "--conclusion", conclusion, *extra)

    def test_advance_on_verified_green(self):
        r = self.advance()
        self.assertEqual(r.returncode, 0, r.stderr)
        with open(os.path.join(self.root, "repo.ci-green.json")) as fh:
            marker = json.load(fh)
        self.assertEqual(marker["commit"], RED)
        self.assertEqual(marker["ci"]["artefact_id"], "17915319602")

    def test_advance_refuses_mismatched_evidence(self):
        self.assertEqual(self.advance(head=GREEN).returncode, 1)
        self.assertEqual(self.advance(conclusion="failure").returncode, 1)
        self.assertEqual(self.advance(conclusion="cancelled").returncode, 1)
        self.assertEqual(self.advance(sha=NEXT).returncode, 1)  # not synced
        r = self.run_checker("--advance-marker", "--commit", RED)
        self.assertEqual(r.returncode, 1)  # missing evidence
        with open(os.path.join(self.root, "repo.ci-green.json")) as fh:
            marker = json.load(fh)
        self.assertEqual(marker["commit"], GREEN)  # never moved

    def test_advance_refuses_regression(self):
        self.assertEqual(self.advance().returncode, 0)
        self.assertEqual(self.advance(sha=GREEN).returncode, 1)

    def test_missing_marker_and_baseline_fail_closed(self):
        os.remove(os.path.join(self.root, "repo.ci-green.json"))
        m = self.manifest(push=[])
        self.assertEqual(self.check(m).returncode, 1)
        os.remove(os.path.join(self.root, "repo.push-baseline.json"))
        self.write_marker(RED)
        r = self.check(m)
        self.assertEqual(r.returncode, 1)
        self.assertIn("bootstrap", r.stderr)


class TestBootstrap(Fixture):
    def test_remote_tree_truncated_refused(self):
        self.write("a.txt", "a\n")
        self.record_push(GREEN, [])
        tree_path = os.path.join(self.root, "tree.json")
        with open(tree_path, "w") as fh:
            json.dump({"sha": "t", "truncated": True, "tree": []}, fh)
        r = self.run_checker("--bootstrap-baseline", "--commit", GREEN,
                             "--remote-tree", tree_path)
        self.assertEqual(r.returncode, 1)

    def test_bootstrap_unknown_commit_refused(self):
        self.write("a.txt", "a\n")
        self.record_push(GREEN, [])
        r = self.run_checker("--bootstrap-baseline", "--commit", NEXT,
                             "--from-local-tree",
                             "--confirm-local-equals-remote")
        self.assertEqual(r.returncode, 1)

    def test_from_local_requires_confirmation(self):
        self.write("a.txt", "a\n")
        self.record_push(GREEN, [])
        r = self.run_checker("--bootstrap-baseline", "--commit", GREEN,
                             "--from-local-tree")
        self.assertEqual(r.returncode, 1)


class TestExploratoryGuard(unittest.TestCase):
    """local-ci.sh: inherited opt-out cannot downgrade; exploratory
    cannot combine with a manifest (cannot promote)."""

    def run_local_ci(self, argv, env_extra):
        env = dict(os.environ, **env_extra)
        env.pop("PUSH_MANIFEST", None)
        env.update(env_extra)
        return subprocess.run(["bash", LOCAL_CI, *argv], env=env,
                              capture_output=True, text=True, timeout=60)

    def test_inherited_env_opt_out_refused(self):
        r = self.run_local_ci([], {"LOCAL_CI_NO_MANIFEST": "1"})
        self.assertEqual(r.returncode, 1)
        self.assertIn("inherited opt-out", r.stderr)

    def test_exploratory_with_manifest_refused(self):
        r = self.run_local_ci(["--exploratory"],
                              {"PUSH_MANIFEST": "/tmp/whatever"})
        self.assertEqual(r.returncode, 1)
        self.assertIn("must never promote", r.stderr)

    def test_exploratory_final_line_certifies_nothing(self):
        with open(LOCAL_CI) as fh:
            script = fh.read()
        self.assertIn("EXPLORATORY — certifies no push snapshot", script)
        self.assertNotIn("advance-marker", script)


if __name__ == "__main__":
    unittest.main(verbosity=2)
