"""One-off qq-code (V10+) export. Requires the MySQL 8 CLI, no Python packages."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
import uuid

MAX_ROWS = 100_000
MAX_BYTES = 32 * 1024 * 1024
ADDRESS = {"sourceRowId", "email", "label", "service", "state", "deletedAt"}
FIELDS = {
    "accounts": ADDRESS | {"serviceLogin", "region", "imapHost", "imapPort",
                           "imapLogin", "folder", "tlsEnabled"},
    "aliases": ADDRESS | {"sourceAccountId", "remoteId"},
    "legacy": {"icloud", "duck", "aliases"},
}

# The old application writes Shanghai local time into DATETIME(6), not UTC.
# Use a literal epoch to stay independent of MySQL session and host time zones.
SQL = """
SET TRANSACTION ISOLATION LEVEL REPEATABLE READ;
START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY;
SELECT 'accounts', JSON_OBJECT(
  'sourceRowId', a.id, 'email', a.primary_email, 'label', a.display_name,
  'service', CASE
    WHEN a.provider='QQ' AND (c.receiving_account_id IS NULL OR c.service_provider='DUCK') THEN 'DUCK'
    WHEN a.provider='ICLOUD' AND (c.receiving_account_id IS NULL OR c.service_provider='ICLOUD') THEN 'ICLOUD'
    ELSE '' END,
  'serviceLogin', COALESCE(c.service_identifier,''), 'region', COALESCE(a.region,''),
  'imapHost', a.imap_host, 'imapPort', a.imap_port, 'imapLogin', a.imap_username,
  'folder', a.imap_folder, 'tlsEnabled', CAST(a.ssl_enabled AS UNSIGNED),
  'state', a.status, 'deletedAt', COALESCE(TIMESTAMPDIFF(MICROSECOND, '1970-01-01 08:00:00', a.deleted_at) DIV 1000, 0))
FROM mail_receiving_accounts a
LEFT JOIN mail_service_credentials c ON c.receiving_account_id=a.id
{accounts_filter}
ORDER BY a.id LIMIT 100001;

SELECT 'aliases', JSON_OBJECT(
  'sourceRowId', p.id, 'sourceAccountId', p.receiving_account_id, 'email', p.email,
  'label', COALESCE(p.label,''),
  'service', CASE p.alias_provider WHEN 'APPLE_HME' THEN 'ICLOUD' WHEN 'DUCK' THEN 'DUCK' ELSE '' END,
  'remoteId', COALESCE(p.remote_id,''), 'state', p.status,
  'deletedAt', COALESCE(TIMESTAMPDIFF(MICROSECOND, '1970-01-01 08:00:00', p.deleted_at) DIV 1000, 0))
FROM mail_privacy_aliases p
{aliases_filter}
ORDER BY p.receiving_account_id, p.id LIMIT 100001;

-- Strict comparisons intentionally count ambiguous legacy matches as unverified.
WITH old_accounts AS (
    SELECT 'ICLOUD' AS service, id, apple_id AS identifier FROM icloud_hme_accounts
    UNION ALL
    SELECT 'DUCK', id, account_identifier FROM duck_mail_accounts
), checked AS (
    SELECT o.service, o.id, c.receiving_account_id AS account_id
    FROM old_accounts o
    LEFT JOIN mail_service_credentials c
      ON c.service_provider=o.service AND BINARY c.service_identifier=BINARY o.identifier
)
SELECT 'legacy', JSON_OBJECT(
  'icloud', (SELECT COUNT(*) FROM checked WHERE service='ICLOUD' AND account_id IS NULL),
  'duck', (SELECT COUNT(*) FROM checked WHERE service='DUCK' AND account_id IS NULL),
  'aliases', (SELECT COUNT(*) FROM private_mailboxes mb
     WHERE NOT EXISTS (
        SELECT 1 FROM checked x
        JOIN mail_privacy_aliases p ON x.account_id=p.receiving_account_id
        WHERE BINARY x.id=BINARY mb.provider_account_id
          AND x.service=CASE mb.provider WHEN 'APPLE_HME' THEN 'ICLOUD' ELSE mb.provider END
          AND p.alias_provider=CASE x.service WHEN 'ICLOUD' THEN 'APPLE_HME' ELSE 'DUCK' END
          AND BINARY LOWER(TRIM(mb.address))=BINARY LOWER(TRIM(p.email))
          AND BINARY p.remote_id=BINARY mb.remote_id)));
COMMIT;
SELECT 'complete', 1;
"""


def as_uuid(value):
    try:
        result = uuid.UUID(value)
    except ValueError:
        raise argparse.ArgumentTypeError("请填写有效的 UUID") from None
    if not result.int:
        raise argparse.ArgumentTypeError("UUID 不能全为 0")
    return str(result)


def query(account_ids):
    # Accept only canonical UUIDs in the one optional SQL filter.
    ids = ",".join("'" + as_uuid(item) + "'" for item in account_ids)
    return SQL.format(
        accounts_filter=f"WHERE a.id IN ({ids})" if ids else "",
        aliases_filter=f"WHERE p.receiving_account_id IN ({ids})" if ids else "",
    ).encode("ascii")


def collect(lines, source_id):
    package = dict(formatVersion=1, sourceId=source_id, packageId=str(uuid.uuid4()),
                   exportedAt=time.time_ns() // 1_000_000, accounts=[], aliases=[])
    legacy = None
    complete = False
    received = 0
    for line in lines:
        received += len(line)
        if received > 2 * MAX_BYTES:
            raise ValueError("数据量过大，请用 --account-id 按主邮箱分包")
        tag, raw = line.decode("utf-8").split("\t", 1)
        row = json.loads(raw)
        if tag in FIELDS and (not isinstance(row, dict) or row.keys() != FIELDS[tag]):
            raise ValueError("查询字段与导出白名单不一致")
        if tag == "legacy" and legacy is None:
            if not all(type(count) is int and count >= 0 for count in row.values()):
                raise ValueError("旧版表统计结果异常")
            legacy = row
        elif tag == "complete" and legacy is not None and not complete and row == 1:
            complete = True
        elif tag in ("accounts", "aliases") and legacy is None:
            if tag == "accounts":
                if row["tlsEnabled"] not in (0, 1):
                    raise ValueError("存在无效的 SSL 开关")
                row["tlsEnabled"] = bool(row["tlsEnabled"])
            package[tag].append(row)
            if len(package["accounts"]) + len(package["aliases"]) > MAX_ROWS:
                raise ValueError("超过 10 万条，请用 --account-id 按主邮箱分包")
        else:
            raise ValueError("查询返回了意外的数据")
    if not complete:
        raise ValueError("只读查询未完成，请检查 MySQL 登录路径、表版本和 SELECT 权限")
    return package, legacy


def write_package(path, package):
    data = json.dumps(package, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    if len(data) > MAX_BYTES:
        raise ValueError("超过 32 MiB，请用 --account-id 按主邮箱分包")
    # Refuse to replace an existing export, even when another export runs concurrently.
    out = open(path, "xb", opener=lambda name, flags: os.open(name, flags, 0o600))
    try:
        with out:
            out.write(data)
            out.flush()
            os.fsync(out.fileno())
    except OSError:
        path.unlink(missing_ok=True)
        raise


def main():
    parser = argparse.ArgumentParser(description="只读导出 qq-code 邮箱及别名")
    parser.add_argument("--login-path", required=True, help="已配置的 MySQL 只读登录路径名称")
    parser.add_argument("--database", required=True, help="旧库名")
    parser.add_argument("--source-id", required=True, type=as_uuid, help="同一旧库共用一个 UUID")
    parser.add_argument("--account-id", type=as_uuid, action="append", default=[], help="限定主邮箱 UUID，可重复")
    parser.add_argument("--output", required=True, type=Path, help="新建的 JSON 文件")
    args = parser.parse_args()
    if not all(re.fullmatch(r"[\w.-]+", s) for s in [args.login_path, args.database]):
        parser.error("登录路径与库名仅支持字母、数字、下划线、点和连字符")
    if args.output.suffix.lower() != ".json":
        parser.error("请选择 .json 输出文件")
    cmd = ["mysql", "--no-defaults", "--login-path=" + args.login_path,
           "--database=" + args.database, "--default-character-set=utf8mb4",
           "--local-infile=0", "--skip-reconnect", "--batch", "--raw", "--quick",
           "--skip-column-names", "--binary-mode"]
    # Do not inherit a plaintext password or echo database errors containing data.
    env = os.environ.copy()
    env.pop("MYSQL_PWD", None)
    try:
        # Feed only the SQL through stdin. A seekable input avoids a blocked
        # stdin pipe when a long list of account IDs is supplied.
        with tempfile.TemporaryFile() as script:
            script.write(query(args.account_id))
            script.seek(0)
            with subprocess.Popen(cmd, stdin=script, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, env=env) as proc:
                try:
                    package, legacy = collect(proc.stdout, args.source_id)
                    if proc.wait() != 0:
                        raise ValueError("MySQL 客户端执行失败")
                finally:
                    if proc.poll() is None:
                        proc.kill()
        if args.account_id and len(package["accounts"]) != len(set(args.account_id)):
            raise ValueError("未找到全部指定的主邮箱，请核对 ID")
        write_package(args.output, package)
    except FileExistsError:
        sys.exit("文件已存在，请选择新的输出文件名")
    except (KeyError, TypeError, UnicodeError, json.JSONDecodeError):
        sys.exit("MySQL 输出格式异常，导出已停止")
    except ValueError as error:
        sys.exit(str(error))
    except OSError:
        sys.exit("请检查 MySQL 8 客户端、输出目录、文件权限及剩余空间")
    print(f"已导出主邮箱 {len(package['accounts'])} 个、别名 {len(package['aliases'])} 个。")
    print(f"全库 V7/V8 无法确认已归并的记录（未导出）：iCloud {legacy['icloud']}、"
          f"Duck {legacy['duck']}、别名 {legacy['aliases']}。")


if __name__ == "__main__":
    main()
