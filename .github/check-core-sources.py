"""Check the resolved sources of the cores linked into AES Oxide."""
import json
import re
import sys
from pathlib import Path

REPOS = {
    'aruanarcade': 'AES_Arcade',
    'aruanbox': 'AES_DOS',
    'aruanbx': 'AES_BX',
    'aruancpsx': 'AES_CPS-X',
    'aruangcx': 'AES_GCX',
    'aruangen': 'AES_GEN',
    'aruanmodelx': 'AES_ModelX',
    'aruanmodel3': 'AES_ModelX',
    'aruanmodel-sound': 'AES_ModelX',
    'aruannex': 'AES_NEX',
    'aruanps2': 'AES_PS2',
    'aruanpsp': 'AES_PSP',
    'aruanpsx': 'AES_PSX',
}


def verify(metadata):
    seen = set()
    revisions = {}
    for package in metadata['packages']:
        name = package['name']
        if name == 'aruangi':
            expected = Path(metadata['workspace_root']) / 'vendor' / 'AES_Intelligence' / 'Cargo.toml'
            if package['source'] or Path(package['manifest_path']).resolve() != expected.resolve():
                raise SystemExit('AruanGI must resolve to the bundled source snapshot')
            continue
        if not name.startswith('aruan'):
            continue
        source = package['source'] or ''
        match = re.fullmatch(r'git\+https://github\.com/aruantec/([\w-]+)\?branch=main#([a-f0-9]{40})', source)
        if not match:
            raise SystemExit(f'{name} must resolve to a locked GitHub revision')
        repo, revision = match.groups()
        if name in REPOS and repo != REPOS[name]:
            raise SystemExit(f'{name} came from {repo}, expected {REPOS[name]}')
        if revisions.setdefault(repo, revision) != revision:
            raise SystemExit(f'Multiple revisions of {repo} in the same build')
        seen.add(name)

    missing = REPOS.keys() - seen
    if missing:
        raise SystemExit('Missing embedded crates: ' + ', '.join(sorted(missing)))
    for repo, revision in sorted(revisions.items()):
        print(f'{repo} {revision}')


if __name__ == '__main__':
    verify(json.load(sys.stdin.buffer))
