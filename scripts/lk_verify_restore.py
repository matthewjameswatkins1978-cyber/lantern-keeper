"""Offline verification for trusted owner exports only. No network, no disk DB."""
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
from contextlib import closing


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(data):
    # Path.read_text and Windows CLI redirection can rewrite embedded CRLF.
    with closing(sqlite3.connect(":memory:")) as db:
        db.set_authorizer(lambda op, *_: sqlite3.SQLITE_DENY if op in
                          (sqlite3.SQLITE_ATTACH, sqlite3.SQLITE_DETACH) else sqlite3.SQLITE_OK)
        db.executescript(data.decode("utf-8-sig"))
        if db.execute("pragma integrity_check").fetchall() != [("ok",)]:
            raise ValueError("SQLite integrity failure")
        if db.execute("pragma foreign_key_check").fetchone():
            raise ValueError("foreign key violation")
        tables = {}
        for name, in db.execute("select name from sqlite_schema where type='table' order by name"):
            quoted = '"' + name.replace('"', '""') + '"'
            rows = []
            for row in db.execute("select * from " + quoted):
                items = [(type(v).__name__, v.hex() if isinstance(v, (bytes, float)) else v)
                         for v in row]
                rows.append(digest(json.dumps(items, ensure_ascii=True).encode()))
            tables[name] = (len(rows), digest("".join(sorted(rows)).encode()))
        if not tables:
            raise ValueError("empty schema")
        schema = db.execute("select type,name,tbl_name,sql from sqlite_schema order by type,name").fetchall()
        return digest(json.dumps([schema, tables], sort_keys=True).encode()), len(tables)


def verify(original, returned, final):
    if original != returned:
        raise ValueError("decrypted offsite bytes differ")
    expected = fingerprint(original)
    if fingerprint(returned) != expected or fingerprint(final) != expected:
        raise ValueError("restored contents or frozen source changed")
    print(json.dumps(dict(sql_sha256=digest(original), sqlite_sha256=expected[0],
                          tables=expected[1])))


if __name__ == "__main__":
    if sys.argv[1:] == ["--test"]:
        sample = b"CREATE TABLE t(x); INSERT INTO t VALUES ('a\r\nb'),(NULL),(X'41'),(1);"
        verify(sample, sample, sample)
        for altered in (sample.replace(b"\r", b""), sample.replace(b"(1)", b"('1')")):
            for args in ((sample, altered, sample), (sample, sample, altered)):
                try:
                    verify(*args)
                except ValueError:
                    continue
                raise RuntimeError("missed drift")
    elif len(sys.argv) == 4:
        verify(*(Path(path).read_bytes() for path in sys.argv[1:]))
    else:
        sys.exit("expected --test or ORIGINAL.sql DECRYPTED.sql FINAL_CHECK.sql")
