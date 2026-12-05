-- pgbench's tables with primary keys from the start (CataSQL needs one per
-- table) and without the timestamp/char columns it does not support yet.
-- pgbench_history gets a random bigint key.
DROP TABLE IF EXISTS pgbench_branches, pgbench_tellers, pgbench_accounts, pgbench_history;
CREATE TABLE pgbench_branches (bid INT PRIMARY KEY, bbalance INT, filler TEXT);
CREATE TABLE pgbench_tellers (tid INT PRIMARY KEY, bid INT, tbalance INT, filler TEXT);
CREATE TABLE pgbench_accounts (aid INT PRIMARY KEY, bid INT, abalance INT, filler TEXT);
CREATE TABLE pgbench_history (hid BIGINT PRIMARY KEY, tid INT, bid INT, aid INT, delta INT);
