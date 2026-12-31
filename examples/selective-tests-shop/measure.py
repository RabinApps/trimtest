"""Make six small edits to each version of the example shop. For each edit: which test files does trimtest select, and
which test files fail in a full run? Needs Node, git and network access for npm. Usage: python3 measure.py
Each version is copied to a temporary folder, so nothing here is changed."""
import concurrent.futures as cf, json, re, shutil, subprocess, sys, tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
EDITS = [  # name, text to find, replacement; the file that holds the text is looked up, because it moves between versions
    ("Free shipping threshold", ">= 5000", ">= 6000"),
    ("Who may edit", 'role === "editor"', 'role === "author"'),
    ("Receipt text", "${to}: $", "${to} paid $"),
    ("Date format", "slice(0, 10)", "slice(2, 10)"),
    ("The sum helper", "reduce((a, b) => a + b, 0)", "reduce((a, b) => b + a, 0)"),
    ("CI workflow", "jobs: {}", "jobs: {a: {}}"),
]
SETUP = 'import { beforeEach } from "vitest";\nimport { resetDb } from "../src/index";\nbeforeEach(() => resetDb());\n'

def run(cwd, cmd):
    p = subprocess.run(cmd, shell=True, cwd=cwd, capture_output=True, text=True)
    return p.stdout + p.stderr

def names(text):
    return sorted(set(re.findall(r"test/(\w+)\.test\.ts", text)))

def measure(label, folder, setup=False, record=False):
    repo = Path(tempfile.mkdtemp()) / "shop"
    shutil.copytree(HERE / folder, repo)
    for shared in ("package.json", "package-lock.json", ".gitignore"):
        shutil.copy(HERE / shared, repo)
    if setup:  # the last version, but with the old setup file put back
        (repo / "test/setup.ts").write_text(SETUP)
        cfg = repo / "vitest.config.ts"
        cfg.write_text(cfg.read_text().replace('.test.ts"]', '.test.ts"], setupFiles: ["test/setup.ts"]'))
        assert "setupFiles" in cfg.read_text()
    run(repo, "npm ci --legacy-peer-deps")
    run(repo, "git init -q . && git add -A && git -c user.name=demo -c user.email=demo@example.com commit -qm base")
    assert "12 passed" in run(repo, "npx vitest run")
    if record:
        assert "12 measured" in run(repo, "npx trimtest record --coverage")
    out = {}
    for name, old, new in EDITS:
        files = [f for f in [*repo.glob("src/*.ts"), *repo.glob(".github/workflows/*")] if old in f.read_text()]
        assert len(files) == 1, (name, files)
        text = files[0].read_text()
        files[0].write_text(text.replace(old, new))
        base = "" if record else "--base HEAD"
        text_out = run(repo, f"npx trimtest select {base}")
        full = "FULL RUN" in text_out
        selected = names(run(repo, f"npx trimtest select {base} --paths"))
        failed = names("\n".join(l for l in run(repo, "npx vitest run").splitlines() if "FAIL" in l))
        files[0].write_text(text)
        out[name] = {"selected": 12 if full else len(selected), "full_run": full, "files": selected, "failed": failed,
                     "missed": [] if full else sorted(set(failed) - set(selected))}
    return label, out

JOBS = [("1 as written", "1-as-written"), ("2 small setup", "2-small-setup"), ("3 direct imports", "3-direct-imports"),
        ("4 small files", "4-small-files"), ("4 with the old setup file", "4-small-files", True),
        ("1 as written, with recorded coverage", "1-as-written", False, True)]
with cf.ThreadPoolExecutor(3) as ex:
    res = dict(ex.map(lambda j: measure(*j), JOBS))
json.dump(res, sys.stdout, indent=1)
for k, v in res.items():
    print(k, [x["selected"] for x in v.values()], "missed", sum((x["missed"] for x in v.values()), []), file=sys.stderr)
print("failing tests per edit:", {n: x["failed"] for n, x in res["1 as written"].items()}, file=sys.stderr)
