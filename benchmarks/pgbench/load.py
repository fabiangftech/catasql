"""Prints INSERT statements for pgbench's data at a scale (argv[1])."""
import sys

scale = int(sys.argv[1])
BATCH = 1000


def rows(values):
    return ",".join(f"({v})" for v in values)


print("INSERT INTO pgbench_branches VALUES "
      + rows(f"{b},0,NULL" for b in range(1, scale + 1)) + ";")
print("INSERT INTO pgbench_tellers VALUES "
      + rows(f"{t},{(t - 1) // 10 + 1},0,NULL" for t in range(1, 10 * scale + 1)) + ";")
for start in range(1, 100000 * scale + 1, BATCH):
    print("INSERT INTO pgbench_accounts VALUES "
          + rows(f"{a},{(a - 1) // 100000 + 1},0,NULL" for a in range(start, start + BATCH)) + ";")
