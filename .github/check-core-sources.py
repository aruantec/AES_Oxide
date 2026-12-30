"""Check the resolved sources of the cores linked into AES Oxide."""
import json
import re
import sys

REPOS = {
    'aes-companion': 'AES_Companion',
    'aruanarcade': 'AES_Arcade',
    'aruandos': 'AES_DOS',
    'aruanbox': 'AES_XBOX',
    'aruanbx': 'AES_BX',
    'aruancpsx': 'AES_CPS-X',
    'aruangcx': 'AES_GCX',
    'aruangen': 'AES_GEN',
    'aruangi': 'AES_GI',
    'aruanmodelx': 'AES_ModelX',
    'aruanmodel3': 'AES_ModelX',
    'aruanmodel-sound': 'AES_ModelX',
    'aruannex': 'AES_NEX',
    'aruanps2': 'AES_PS2',
    'aruanps4': 'AES_PS4',
    'aruanpsp': 'AES_PSP',
    'aruanpsx': 'AES_PSX',
}


def verify(metadata):
    seen = set()
    revisions = {}
    for package in metadata['packages']:
        name = package['name']
        if not name.startswith('aruan') and name not in REPOS:
            continue
        source = package['source'] or ''
        match = re.fullmatch(r'git\+https://github\.com/aruantec/([\w-]+)\?branch=main#([a-f0-9]{40})', source)
        if not match:
            raise SystemExit(f'{name} must resolve to a locked GitHub revision')
        repo, revision = match.groups()
        # The Media Foundation adapter is only linked on Windows.
        if name == 'aruanps4-system-avc' and repo != REPOS['aruanps4']:
            raise SystemExit(f'{name} must come from AES_PS4')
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
