import stat
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

from authorize import authorize
from firmware import IMAGES, unpack


class Authorization(unittest.TestCase):
    def setUp(self):
        self.repo = {"id": 1, "owner": {"login": "org"}}
        self.run = dict(id=12, head_repository=self.repo, head_sha="head", head_branch="feature",
                        actor={"login": "alice"}, event="pull_request", conclusion="success",
                        path=".github/workflows/rust.yml", updated_at="10")
        self.pr = dict(number=7, state="open", base={"ref": "main"}, user={"login": "alice"},
                       head=dict(sha="head", ref="feature", repo=self.repo), updated_at="11")
        self.comment = dict(action="created", issue=dict(number=7, pull_request={}),
                            comment=dict(body="/hil", user={"login": "alice"}, created_at="11"))
        self.artifact = dict(name="hil-firmware-7-head", id=99, expired=False, created_at="09")
        self.xtensa = dict(self.artifact, name="hil-xtensa-7-head", id=100)
        self.responses = {
            "collaborators/alice/permission": {"permission": "write"},
            "collaborators/bob/permission": {"permission": "read"},
            "pulls/7": self.pr,
            "pulls?base=main&state=open&head=org%3Afeature": [self.pr],
            "actions/workflows/rust.yml/runs?event=pull_request&head_sha=head": {"workflow_runs": [self.run]},
            "actions/runs/12/artifacts?name=hil-xtensa-7-head": {"artifacts": [self.xtensa]},
            "actions/runs/12/artifacts?name=hil-firmware-7-head": {"artifacts": [self.artifact]},
        }
        mock = patch("authorize.api", side_effect=self.responses.__getitem__)
        mock.start()
        self.addCleanup(mock.stop)

    def automatic(self):
        return authorize("workflow_run", dict(repository={"id": 1}, workflow_run=self.run), "main")

    def manual(self):
        return authorize("issue_comment", self.comment, "main")

    def test_writer(self):
        self.assertEqual(self.automatic(), ("head", "head", 0, 0))
        self.repo["id"] = 2
        self.assertEqual(self.automatic(), ("main", "head", 99, 100))

    def test_both_actor_and_author_need_write(self):
        self.run["actor"]["login"] = "bob"
        self.assertIsNone(self.automatic())
        self.run["actor"]["login"] = "alice"
        self.pr["user"]["login"] = "bob"
        self.assertIsNone(self.automatic())
        self.assertEqual(self.manual(), ("main", "head", 99, 100))

    def test_unauthorized_comment(self):
        self.comment["action"] = "edited"
        self.assertIsNone(self.manual())
        self.comment["action"] = "created"
        self.comment["comment"]["user"]["login"] = "bob"
        self.assertIsNone(self.manual())

    def test_mismatched_build(self):
        for field, value in (("head_sha", "old"), ("head_repository", {"id": 4, "owner": self.repo["owner"]}),
                             ("conclusion", "failure"), ("path", "other.yml")):
            with self.subTest(field=field), patch.dict(self.run, {field: value}):
                self.assertIsNone(self.automatic())
                with self.assertRaises(ValueError):
                    self.manual()

    def test_stale_approval(self):
        for obj, field in ((self.pr, "updated_at"), (self.run, "updated_at"),
                           (self.artifact, "created_at"), (self.xtensa, "created_at")):
            with patch.dict(obj, {field: "12"}), self.assertRaises(ValueError):
                self.manual()
        self.artifact["expired"] = True
        with self.assertRaises(ValueError):
            self.manual()


class Firmware(unittest.TestCase):
    def check_archive(self, extra="wl55-join", data=None, mode=stat.S_IFREG):
        elf = b"\x7fELF\x01\x01" + bytes(10) + b"\x02\x00\x28\x00" + bytes(32)
        with tempfile.TemporaryDirectory() as directory:
            archive = Path(directory) / "images.zip"
            with zipfile.ZipFile(archive, "w") as z:
                for name in IMAGES - {"wl55-join"}:
                    z.writestr(name, elf)
                info = zipfile.ZipInfo(extra)
                info.external_attr = mode << 16
                z.writestr(info, data or elf)
            dest = Path(directory) / "images"
            unpack(archive, dest)
            self.assertEqual({p.name for p in dest.iterdir()}, IMAGES)
            self.assertFalse(any(p.stat().st_mode & 0o111 for p in dest.iterdir()))

    def test_images(self):
        self.check_archive()

    def test_invalid_images(self):
        for options in (dict(extra="../escape"), dict(mode=stat.S_IFLNK), dict(data=bytes(52))):
            with self.subTest(options=options), self.assertRaises(ValueError):
                self.check_archive(**options)

    def test_xtensa(self):
        elf = b"\x7fELF\x01\x01" + bytes(10) + b"\x02\x00\x5e\x00" + bytes(32)
        app = b"\xe9" + bytes(11) + b"\x09\x00" + bytes(38)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            arm = root / "arm.zip"
            with zipfile.ZipFile(arm, "w") as z:
                for name in IMAGES:
                    z.writestr(name, elf.replace(b"\x5e", b"\x28"))
            esp = root / "esp.zip"

            def extract(files, dest):
                with zipfile.ZipFile(esp, "w") as z:
                    for name, data in files.items():
                        z.writestr(name, data)
                unpack(arm, dest, esp)

            images = {"lr2021-join": elf, "lr2021-join.bin": app}
            extract(images, root / "ok")
            for name, expected in images.items():
                self.assertEqual((root / "ok" / name).read_bytes(), expected)
            for i, files in enumerate([
                {"lr2021-join": elf},
                {**images, "extra": app},
                {**images, "lr2021-join": elf.replace(b"\x5e", b"\x28")},
                {**images, "lr2021-join.bin": bytes(52)},
                {**images, "lr2021-join.bin": app + bytes(0x600000)},
            ]):
                with self.subTest(case=i), self.assertRaises(ValueError):
                    extract(files, root / str(i))
