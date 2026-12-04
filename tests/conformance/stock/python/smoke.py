"""Stock psycopg 3 against catasqld: the step-4b driver smoke test.

Usage: CATASQL_URL=postgresql://catasql:pencil@127.0.0.1:5432/catasql python smoke.py
"""

import math
import os
import sys

import psycopg
from psycopg import errors

URL = os.environ.get("CATASQL_URL", "postgresql://catasql:pencil@127.0.0.1:5432/catasql")


def main() -> None:
    with psycopg.connect(URL, autocommit=True) as conn:
        cur = conn.cursor()
        assert cur.execute("SELECT 1").fetchone() == (1,)
        version = cur.execute("SELECT version()").fetchone()[0]
        assert "CataSQL" in version, version
        assert conn.info.parameter_status("server_version").startswith("16.0")

        cur.execute(
            "CREATE TABLE py_items (id BIGINT PRIMARY KEY, name TEXT NOT NULL,"
            " qty INT, price DOUBLE PRECISION, ok BOOLEAN)"
        )
        insert = "INSERT INTO py_items VALUES (%s, %s, %s, %s, %s)"
        cur.execute(insert, (1, "apple", 10, 1.5, True))
        assert cur.rowcount == 1
        cur.execute(insert, (2, "pear", None, math.inf, None))
        # Server-side prepared statement (psycopg prepares after 5 runs; force it).
        cur.execute(insert, (3, "fig", 7, 0.25, False), prepare=True)

        row = cur.execute("SELECT id, name, qty, price, ok FROM py_items WHERE id = %s", (1,)).fetchone()
        assert row == (1, "apple", 10, 1.5, True), row
        row = cur.execute("SELECT qty, price, ok FROM py_items WHERE id = %s", (2,)).fetchone()
        assert row == (None, math.inf, None), row
        # Binary results.
        row = conn.cursor(binary=True).execute("SELECT id, name FROM py_items WHERE name = %s", ("fig",)).fetchone()
        assert row == (3, "fig"), row

        try:
            cur.execute(insert, (1, "dup", 0, 0.0, False))
            raise AssertionError("duplicate key accepted")
        except errors.UniqueViolation:
            pass

    # Transactions through the driver.
    with psycopg.connect(URL) as conn:
        conn.execute("INSERT INTO py_items (id, name) VALUES (%s, %s)", (4, "kiwi"))
        conn.rollback()
        assert conn.execute("SELECT id FROM py_items WHERE id = %s", (4,)).fetchone() is None
        conn.execute("INSERT INTO py_items (id, name) VALUES (%s, %s)", (5, "lime"))
        conn.commit()
        assert conn.execute("SELECT name FROM py_items WHERE id = %s", (5,)).fetchone() == ("lime",)

    print("psycopg", psycopg.__version__, "ok")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:  # noqa: BLE001 - print and fail the run
        print("psycopg FAILED:", repr(e), file=sys.stderr)
        raise
