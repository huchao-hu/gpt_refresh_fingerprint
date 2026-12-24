"""Synthetic data only. Exercise the actual projections without a MySQL server."""
import argparse
from datetime import datetime
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

import export_mail

SOURCE = "10000000-0000-4000-8000-000000000001"
QQ = "20000000-0000-4000-8000-000000000001"
APPLE = "20000000-0000-4000-8000-000000000002"


def sample_rows(account_ids=()):
    # A small, deliberately incomplete V7-V10 schema. There are no payload,
    # password, message, attachment, schedule or task columns to read.
    db = sqlite3.connect(":memory:")
    db.executescript(f"""
    CREATE TABLE mail_receiving_accounts(id,primary_email,display_name,provider,region,
        imap_host,imap_port,imap_username,imap_folder,ssl_enabled,status,deleted_at);
    INSERT INTO mail_receiving_accounts VALUES
      ('{QQ}','Main+X@example.test','示例主邮箱','QQ',NULL,'imap.qq.com',993,'LoginCase','INBOX',1,'ACTIVE',NULL),
      ('{APPLE}','other@example.test','示例 B','ICLOUD','CN','imap.mail.me.com',143,'Other','INBOX',0,'DISABLED',NULL);
    CREATE TABLE mail_service_credentials(receiving_account_id,service_provider,service_identifier);
    INSERT INTO mail_service_credentials VALUES ('{APPLE}','ICLOUD','AppleCase');
    CREATE TABLE mail_privacy_aliases(id,receiving_account_id,email,label,alias_provider,remote_id,status,deleted_at);
    INSERT INTO mail_privacy_aliases VALUES
      ('30000000-0000-4000-8000-000000000001','{QQ}','alias@duck.com',NULL,'DUCK',NULL,'ACTIVE',NULL),
      ('30000000-0000-4000-8000-000000000002','{APPLE}','other@icloud.com','用途','APPLE_HME','xyz','DISABLED','2026-01-01 08:00:00.567890');
    CREATE TABLE icloud_hme_accounts(id,apple_id);
    INSERT INTO icloud_hme_accounts VALUES('A','AppleCase');
    CREATE TABLE duck_mail_accounts(id,account_identifier);
    INSERT INTO duck_mail_accounts VALUES('B','unverified');
    CREATE TABLE private_mailboxes(provider_account_id,provider,address,remote_id);
    INSERT INTO private_mailboxes VALUES('A','ICLOUD','other@icloud.com','xyz'),('A','ICLOUD','extra@icloud.com','abc');
    PRAGMA query_only=1;
    """)

    def elapsed_us(unit, start, end):
        if end is None:
            return None
        diff = datetime.fromisoformat(end) - datetime.fromisoformat(start)
        return (diff.days * 86400 + diff.seconds) * 1_000_000 + diff.microseconds

    db.create_function("TIMESTAMPDIFF", 3, elapsed_us)
    sql = export_mail.query(account_ids).decode("ascii")
    sql = sql.replace("MICROSECOND,", "'MICROSECOND',").replace(" DIV ", " / ").replace("BINARY ", "")
    lines = []
    try:
        for statement in sql.split(";"):
            if not statement.strip() or statement.strip().startswith(("SET ", "START ", "COMMIT")):
                continue
            for tag, data in db.execute(statement):
                lines.append(f"{tag}\t{data}\n".encode("utf-8"))
    finally:
        db.close()
    return lines


class ExportTests(unittest.TestCase):
    def test_projection_flags_time_and_legacy_counts(self):
        package, legacy = export_mail.collect(sample_rows(), SOURCE)
        self.assertEqual(legacy, {"icloud": 0, "duck": 1, "aliases": 1})
        self.assertEqual(set(package), {"formatVersion", "sourceId", "packageId",
                                        "exportedAt", "accounts", "aliases"})
        a, b = package["accounts"]
        self.assertEqual((a["label"], a["service"], a["serviceLogin"], a["imapLogin"]),
                         ("示例主邮箱", "DUCK", "", "LoginCase"))
        self.assertIs(a["tlsEnabled"], True)
        self.assertIs(b["tlsEnabled"], False)
        self.assertEqual(b["serviceLogin"], "AppleCase")
        alias = package["aliases"][1]
        self.assertEqual((alias["service"], alias["sourceAccountId"], alias["deletedAt"]),
                         ("ICLOUD", APPLE, 1767225600567))

    def test_filter_applies_to_children_and_package_is_not_overwritten(self):
        lines = sample_rows([QQ])
        one, _ = export_mail.collect(lines, SOURCE)
        two, _ = export_mail.collect(lines, SOURCE)
        self.assertEqual(one["sourceId"], two["sourceId"])
        self.assertNotEqual(one["packageId"], two["packageId"])
        self.assertEqual([a["sourceAccountId"] for a in one["aliases"]], [QQ])
        self.assertEqual([a["sourceRowId"] for a in one["accounts"]], [QQ])
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "test.json"
            export_mail.write_package(out, one)
            with self.assertRaises(FileExistsError):
                export_mail.write_package(out, two)
            self.assertEqual(json.loads(out.read_text("utf-8")), one)

    def test_incomplete_result_extra_column_and_invalid_filter_are_rejected(self):
        lines = sample_rows()
        with self.assertRaises(ValueError):
            export_mail.collect(lines[:-1], SOURCE)
        with patch.object(export_mail, "MAX_ROWS", 1), self.assertRaises(ValueError):
            export_mail.collect(lines, SOURCE)
        lines[0] = lines[0].replace(b"{", b'{"extra":"forbidden",', 1)
        with self.assertRaises(ValueError):
            export_mail.collect(lines, SOURCE)
        with self.assertRaises(argparse.ArgumentTypeError):
            export_mail.query(["not-an-id"])


if __name__ == "__main__":
    unittest.main()
