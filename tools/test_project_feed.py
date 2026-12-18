"""Run with python -m unittest discover -s tools -p test_project_feed.py"""
import unittest
from project_feed import release


def row(tag, date, names, draft=False, pre=False):
    return dict(tag_name=tag, published_at=date, draft=draft, prerelease=pre,
                assets=[dict(name=n, state="uploaded", size=123) for n in names])


class CommunityIndex(unittest.TestCase):
    def test_require_published_release_with_asset(self):
        for rows in ([], [row("v1", "2026-03-20", [])],
                     [row("v1", "2026-03-20", ["source.zip", "debug-win.zip"])],
                     [row("draft", "2026-03-20", ["game-win.zip"], draft=True)]):
            self.assertIsNone(release(rows))

    def test_pick_stable_or_preview_launcher(self):
        launcher = row("v2", "2026-03-21", ["Launcher.exe"], pre=True)
        stable = row("v1", "2026-03-20", ["game-linux.tar.gz"])
        self.assertEqual(release([launcher])["assets"], ["Launcher.exe"])
        self.assertEqual(release([launcher, stable])["tag"], "v1")
        self.assertEqual(release([stable, launcher])["tag"], "v1")
