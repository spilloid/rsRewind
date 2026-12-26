"""Run with unittest on Linux against a disposable, synthetic recording store."""
import sqlite3
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock

import bridge


class Queue(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.db = sqlite3.connect(":memory:")
        self.addCleanup(self.db.close)
        self.db.row_factory = sqlite3.Row
        sql = Path(__file__).parent / "../../crates/rsrewind-storage/src/sql/0001_initial.sql"
        # Older system SQLite on Debian does not implement FTS5 secure-delete.
        self.db.executescript("\n".join(line for line in sql.read_text().splitlines()
                                         if "VALUES ('secure-delete'" not in line))
        self.body = b"RIFF1234WEBPtest"
        self.relative = "media/2026/12/26/20261226T200909693Z_m1.webp"
        self.file = self.root / self.relative
        self.file.parent.mkdir(parents=True)
        self.file.write_bytes(self.body)
        self.db.execute("""INSERT INTO visual_states
            (monitor_id,captured_at,media_path,width,height,byte_size)
            VALUES(1,1798315749693,?,100,100,?)""", (self.relative, len(self.body)))
        self.db.commit()
        self.job = bridge.next_job(self.db, 0)
        self.remote = Mock()
        self.doc = dict(width=100, height=100, blocks=[
            dict(text=word, x=1, y=i * 5, width=20, height=5, confidence=0.9)
            for i, word in enumerate(["synthetic", "needle"])])
        self.remote.recognize.return_value = self.doc
        (self.root / "config.toml").write_text("[ocr]\nenabled=false\n")
        (self.root / "enabled").write_text("pending-and-future")

    def run_job(self):
        bridge.process(self.db, self.root, self.root, self.job, self.remote)

    def test_index(self):
        self.run_job()
        self.remote.recognize.assert_called_once_with(self.body)
        self.assertEqual(self.db.execute("SELECT text FROM ocr_fts WHERE ocr_fts MATCH 'needle'").fetchone()[0],
                         "synthetic\nneedle")
        self.assertEqual(self.db.execute("SELECT count(*) FROM ocr_blocks").fetchone()[0], 2)
        self.assertIsNone(bridge.next_job(self.db, 0))
        self.run_job()
        self.remote.recognize.assert_called_once()

    def test_gpu_identity(self):
        self.doc["engine"] = bridge.GPU_ENGINE
        self.run_job()
        self.assertEqual(self.db.execute("SELECT ocr_engine FROM visual_states").fetchone()[0],
                         bridge.GPU_ENGINE)

    def test_unknown_worker(self):
        self.doc["engine"] = "unrecognized"
        with self.assertRaises(ValueError):
            self.run_job()
        self.assertIsNotNone(bridge.next_job(self.db, 0))

    def test_skipped_cutoff(self):
        with self.db:
            self.db.execute("UPDATE visual_states SET ocr_status='skipped'")
        self.assertIsNone(bridge.next_job(self.db, 1))
        self.assertIsNotNone(bridge.next_job(self.db, 0))

    def test_inflight_forget(self):
        def forget(_):
            with self.db:
                self.db.execute("DELETE FROM visual_states")
            return self.doc
        self.remote.recognize.side_effect = forget
        self.run_job()
        self.assertEqual(self.db.execute("SELECT count(*) FROM ocr_fts").fetchone()[0], 0)

    def test_stale_and_revoked(self):
        (self.root / "config.toml").write_text("[ocr]\nenabled=true")
        self.run_job()
        (self.root / "config.toml").write_text("[ocr]\nenabled=false")
        self.db.execute("UPDATE visual_states SET media_path='changed.webp'")
        self.run_job()
        self.remote.recognize.assert_not_called()

    def test_offline_retry(self):
        self.remote.recognize.side_effect = TimeoutError
        with self.assertRaises(TimeoutError):
            self.run_job()
        self.assertIsNotNone(bridge.next_job(self.db, 0))

    def test_symlink(self):
        other = self.root / "another"
        self.file.rename(other)
        self.file.symlink_to(other)
        self.run_job()
        self.remote.recognize.assert_not_called()
        self.assertEqual(self.db.execute("SELECT ocr_status FROM visual_states").fetchone()[0], "failed")

    def test_invalid_boxes(self):
        self.doc["blocks"][0]["x"] = -100
        with self.assertRaises(ValueError):
            self.run_job()
        self.assertIsNotNone(bridge.next_job(self.db, 0))

    def test_rollback(self):
        self.db.execute("""CREATE TRIGGER fail_write BEFORE UPDATE ON visual_states
                           BEGIN SELECT RAISE(ABORT, 'fail'); END""")
        with self.assertRaises(sqlite3.IntegrityError):
            self.run_job()
        self.assertEqual(self.db.execute("SELECT count(*) FROM ocr_blocks").fetchone()[0], 0)
        self.assertEqual(self.db.execute("SELECT count(*) FROM ocr_fts").fetchone()[0], 0)


if __name__ == "__main__":
    unittest.main()
