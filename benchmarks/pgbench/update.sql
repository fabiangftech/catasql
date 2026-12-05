-- Write transaction without hot rows: pgbench's simple-update (-N), with
-- history rows marked tid = 0 so the balance invariant can be checked.
\set aid random(1, 100000 * :scale)
\set delta random(-5000, 5000)
\set hid random(1, 9000000000000000000)
BEGIN;
UPDATE pgbench_accounts SET abalance = abalance + :delta WHERE aid = :aid;
SELECT abalance FROM pgbench_accounts WHERE aid = :aid;
INSERT INTO pgbench_history (hid, tid, bid, aid, delta) VALUES (:hid, 0, 0, :aid, :delta);
COMMIT;
