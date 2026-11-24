import hashlib
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from scripts import soranoha_archives as archives


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.directory = Path(folder.name)
        self.name = "soranoha-ndc-815-plaintext.zip"
        self.path = self.directory / self.name
        self.payload = b"pinned content"
        self.digest = hashlib.sha256(self.payload).hexdigest()

    def test_verified_cache_hit_uses_no_network(self):
        self.path.write_bytes(self.payload)
        with patch.object(archives, "urlopen") as request:
            self.assertEqual(
                archives.fetch(self.name, self.directory, self.digest), self.path
            )
            request.assert_not_called()

    def test_download_publishes_verified_bytes(self):
        with patch.object(archives, "urlopen", return_value=io.BytesIO(self.payload)) as request:
            self.assertEqual(
                archives.fetch(self.name, self.directory, self.digest), self.path
            )
        request.assert_called_once_with(
            f"https://soranoha.org/bulk/ndc/{self.name}", timeout=300
        )
        self.assertEqual(self.path.read_bytes(), self.payload)
        self.assertEqual(list(self.directory.iterdir()), [self.path])

    def test_changed_download_does_not_replace_existing_file(self):
        self.path.write_bytes(b"cached original")
        with patch.object(archives, "urlopen", return_value=io.BytesIO(b"different")):
            with self.assertRaisesRegex(ValueError, "expected SHA-256"):
                archives.fetch(self.name, self.directory, self.digest)
        self.assertEqual(self.path.read_bytes(), b"cached original")
        self.assertEqual(list(self.directory.iterdir()), [self.path])

    def test_urls_cover_full_author_and_classification_archives(self):
        self.assertEqual(
            archives.archive_url("soranoha-plaintext.zip"),
            "https://soranoha.org/bulk/soranoha-plaintext.zip",
        )
        name = "soranoha-Akutagawa_Ryunosuke-000879-plaintext.zip"
        self.assertEqual(
            archives.archive_url(name), f"https://soranoha.org/bulk/authors/{name}"
        )
        with self.assertRaises(ValueError):
            archives.archive_url("../outside.zip")
