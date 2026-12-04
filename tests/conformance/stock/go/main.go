// Stock pgx v5 against catasqld: the step-4b driver smoke test.
//
// Usage: CATASQL_URL=postgresql://catasql:pencil@127.0.0.1:5432/catasql go run .
package main

import (
	"context"
	"errors"
	"fmt"
	"math"
	"os"
	"strings"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
)

func check(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "pgx FAILED:", err)
		os.Exit(1)
	}
}

func expect(ok bool, format string, args ...any) {
	if !ok {
		check(fmt.Errorf(format, args...))
	}
}

func main() {
	ctx := context.Background()
	url := os.Getenv("CATASQL_URL")
	if url == "" {
		url = "postgresql://catasql:pencil@127.0.0.1:5432/catasql"
	}
	conn, err := pgx.Connect(ctx, url)
	check(err)
	defer conn.Close(ctx)

	var one int32
	check(conn.QueryRow(ctx, "SELECT 1").Scan(&one))
	expect(one == 1, "SELECT 1 = %d", one)
	var version string
	check(conn.QueryRow(ctx, "SELECT version()").Scan(&version))
	expect(strings.Contains(version, "CataSQL"), "version() = %q", version)

	_, err = conn.Exec(ctx, `CREATE TABLE go_items (id BIGINT PRIMARY KEY, name TEXT NOT NULL,
		qty INT, price DOUBLE PRECISION, ok BOOLEAN)`)
	check(err)

	// pgx prepares (Parse/Describe) every statement and binds binary parameters.
	insert := "INSERT INTO go_items VALUES ($1, $2, $3, $4, $5)"
	tag, err := conn.Exec(ctx, insert, int64(1), "apple", int32(10), 1.5, true)
	check(err)
	expect(tag.RowsAffected() == 1, "rows affected = %d", tag.RowsAffected())
	_, err = conn.Exec(ctx, insert, 2, "pear", nil, math.Inf(1), nil)
	check(err)

	var (
		id    int64
		name  string
		qty   *int32
		price float64
		ok    *bool
	)
	check(conn.QueryRow(ctx, "SELECT id, name, qty, price, ok FROM go_items WHERE id = $1", 1).
		Scan(&id, &name, &qty, &price, &ok))
	expect(id == 1 && name == "apple" && *qty == 10 && price == 1.5 && *ok, "row 1 = %v %v %v %v %v", id, name, *qty, price, *ok)
	check(conn.QueryRow(ctx, "SELECT qty, price, ok FROM go_items WHERE id = $1", 2).Scan(&qty, &price, &ok))
	expect(qty == nil && math.IsInf(price, 1) && ok == nil, "row 2 = %v %v %v", qty, price, ok)

	// Simple protocol too (what poolers like PgBouncer in transaction mode force).
	check(conn.QueryRow(ctx, "SELECT name FROM go_items WHERE id = $1", pgx.QueryExecModeSimpleProtocol, 2).Scan(&name))
	expect(name == "pear", "simple protocol name = %q", name)

	_, err = conn.Exec(ctx, insert, 1, "dup", 0, 0.0, false)
	var pgErr *pgconn.PgError
	expect(errors.As(err, &pgErr) && pgErr.Code == "23505", "duplicate insert: %v", err)

	tx, err := conn.Begin(ctx)
	check(err)
	_, err = tx.Exec(ctx, "INSERT INTO go_items (id, name) VALUES ($1, $2)", 4, "kiwi")
	check(err)
	check(tx.Rollback(ctx))
	err = conn.QueryRow(ctx, "SELECT id FROM go_items WHERE id = $1", 4).Scan(&id)
	expect(errors.Is(err, pgx.ErrNoRows), "rolled back row is visible: %v", err)

	fmt.Println("pgx ok")
}
