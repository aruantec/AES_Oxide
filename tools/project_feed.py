"""Build the public AES release index. Only read data; never run project code."""
import datetime as dt
import io
import json
import os
from pathlib import Path
import re
import time
from urllib.request import Request, urlopen
from urllib.error import HTTPError
import zipfile
import yaml

SITE = "https://aruantec.github.io/AES_Rustified/projects.json"
KINDS = {"decomps": "decomp", "ports": "port", "recomps": "recomp"}
REPO = re.compile(r"[\w.-]+/[\w.-]+", re.ASCII)


def get(url):
    headers = {"User-Agent": "AES-Oxide-catalog"}
    if url.startswith("https://api.github.com/") and os.getenv("GH_TOKEN"):
        headers["Authorization"] = "Bearer " + os.environ["GH_TOKEN"]
    with urlopen(Request(url, headers=headers), timeout=30) as resp:
        return resp.read()


def candidates():
    data = get("https://codeload.github.com/Nio03/unricopie/zip/refs/heads/main")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        stats = json.loads(archive.read(next(n for n in archive.namelist() if n.endswith("/src/data/stats.json"))))
        def english(value):
            if isinstance(value, dict):
                value = value.get("en")
            return str(value or "")[:1200]

        for path in sorted(archive.namelist()):
            if "/src/data/" not in path or not path.endswith(".yaml"):
                continue
            kind = KINDS.get(path.split("/")[-2])
            if not kind:
                continue
            y = yaml.safe_load(archive.read(path))
            repo = str(y.get("repo", ""))
            if not REPO.fullmatch(repo) or y.get("takedown"):
                continue
            info = stats.get(repo, {})
            yield dict(repo=repo, name=str(y.get("name") or repo.split("/")[1]),
                       reported=info.get("version") or "", activity=info.get("versionAt") or info.get("pushedAt") or "",
                       description=english(y.get("desc")), requirements=english(y.get("requirements")),
                       status=str(y.get("status") or ""),
                       console=str(y.get("console") or "pc").lower(), kind=kind)


def release(rows):
    for r in sorted(rows, key=lambda x: (not x["prerelease"], x.get("published_at") or ""), reverse=True):
        if r["draft"] or not r["published_at"]:
            continue
        assets = [a["name"] for a in r["assets"] if a["state"] == "uploaded" and a["size"]
                  and re.search(r"\.(zip|7z|exe|appimage|tar\.(gz|xz|zst)|tgz|dmg|apk|msi|deb|pkg|rpm)$", a["name"], re.I)
                  and not re.search(r"source|symbols|debug|[-_]src[.-]|-lsp-|^config\.exe", a["name"], re.I)]
        if assets:
            return dict(tag=r["tag_name"], date=r["published_at"], assets=assets)


def main():
    old = {}
    try:
        old = {p["repo"].lower(): p for p in json.loads(get(SITE))}
    except HTTPError as e:
        if e.code != 404:
            raise
    entries = json.loads(Path("src/emulation/decomp/seed.json").read_text(encoding="utf8"))
    projects = {p["repo"].lower(): p for p in candidates()}
    for p in entries:
        key = p["repo"].lower()
        project = projects.setdefault(key, p.copy())
        if "profile" in p:
            project["profile"] = p["profile"]
    # New releases first, then rotate the longest-unchecked repositories.
    # Remember empty results separately, never send them to AES.
    try:
        checks = json.loads(get(SITE.replace("projects.json", "checks.json")))
    except HTTPError as e:
        if e.code != 404:
            raise
        checks = {}
    def priority(key):
        previous = checks.get(key, {})
        new_tag = projects[key].get("reported") and projects[key].get("reported") != previous.get("version")
        return (bool(new_tag), -previous.get("time", 0), projects[key].get("activity", ""))
    due = set(sorted(projects, key=priority, reverse=True)[:800])
    out = []
    failed = 0
    now = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    for key, project in sorted(projects.items()):
        if key not in due:
            if key in old:
                out.append(old[key])
            continue
        time.sleep(0.35)
        try:
            r = release(json.loads(get(f"https://api.github.com/repos/{key}/releases?per_page=20")))
        except (OSError, ValueError) as e:
            if isinstance(e, HTTPError) and e.code in (404, 410, 451):
                continue
            failed += 1
            if key in old:
                out.append(old[key])
            continue
        first_check = key not in checks
        checks[key] = {"time": int(time.time()), "version": project.pop("reported", "")}
        project.pop("activity", None)
        if r:
            added = old.get(key, {}).get("added") or (r["date"] if first_check and not old else now)
            out.append(dict(project, **r, added=added))
    if failed > len(due) / 10 or len(out) < max(5, len(old) * .75):
        raise SystemExit("Incomplete refresh; keeping last public index")
    Path("public").mkdir(exist_ok=True)
    Path("public/checks.json").write_text(json.dumps(checks, separators=(",", ":")), encoding="utf8")
    Path("public/projects.json").write_text(json.dumps(out, separators=(",", ":")), encoding="utf8")
    Path("public/index.html").write_text('<a href="projects.json">AES project index</a> · Project metadata from <a href="https://github.com/Nio03/unricopie">Recompendium</a> and GitHub Releases. Adapted metadata under <a href="https://creativecommons.org/licenses/by-sa/4.0/">CC BY-SA 4.0</a>.', encoding="utf8")


if __name__ == "__main__":
    main()
