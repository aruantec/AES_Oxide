"""Resolve sibling projects from GitHub only in the Actions checkout."""
import os
from pathlib import Path
import re
import subprocess

PROJECTS = (
    ('AES_DOS', 'AruanDOS', ('aruandos',)),
    ('AES_XBOX', 'AruanBox', ('aruanbox',)),
    ('AES_PS4', 'AruanPS4', ('aruanps4', 'aruanps4-native', 'aruanps4-system-avc')),
    ('AES_Companion', 'AESCompanion', ('aes-companion',)),
)


def pin(toml, packages, project, folder, crates, revision):
    if not re.fullmatch('[0-9a-f]{40}', revision):
        raise SystemExit(f'No main revision available at aruantec/{project}')
    repo = f'https://github.com/aruantec/{project}'
    # Features stay as they are.
    local = f'{crates[0]} = {{ path = "../{folder}"'
    if toml.count(local) != 1:
        raise SystemExit(f'Expected one local {folder} dependency in Cargo.toml')
    git_dep = f'{crates[0]} = {{ git = "{repo}", branch = "main"'
    source = f'source = "git+{repo}?branch=main#{revision}"'
    for name in crates:
        pattern = rf'(?m)^name = "{re.escape(name)}"\nversion = "[^"\n]+"\n(?=dependencies = \[)'
        packages, count = re.subn(pattern, lambda m: m[0] + source + '\n', packages)
        if count != 1:
            raise SystemExit(f'Expected one local {name} package in Cargo.lock')
    return toml.replace(local, git_dep), packages


def main():
    if os.environ.get('GITHUB_ACTIONS') != 'true':
        raise SystemExit('Local builds use the sibling checkout paths directly')
    manifest, lock = Path('Cargo.toml'), Path('Cargo.lock')
    toml = manifest.read_text(encoding='utf-8')
    packages = lock.read_text(encoding='utf-8')
    for project, folder, crates in PROJECTS:
        repo = f'https://github.com/aruantec/{project}'
        ref = subprocess.check_output(['git', '--no-pager', 'ls-remote', repo, 'refs/heads/main'], text=True)
        revision = ref.partition('\t')[0]
        toml, packages = pin(toml, packages, project, folder, crates, revision)
        print(f'{project} {revision}')
    # Keep --locked. Only the source fields of the local crates change.
    manifest.write_text(toml, encoding='utf-8')
    lock.write_text(packages, encoding='utf-8')


if __name__ == '__main__':
    main()
