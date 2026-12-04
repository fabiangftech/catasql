// Stock pgjdbc against catasqld: the step-4b driver smoke test.
//
// Usage (JDK 11+ single-file launcher):
//   CATASQL_URL=jdbc:postgresql://127.0.0.1:5432/catasql java -cp postgresql.jar Smoke.java

import java.sql.Connection;
import java.sql.DriverManager;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.sql.Statement;
import java.sql.Types;
import java.util.Properties;

public class Smoke {
    static void expect(boolean ok, String what) {
        if (!ok) {
            throw new AssertionError(what);
        }
    }

    public static void main(String[] args) throws Exception {
        String url = System.getenv().getOrDefault("CATASQL_URL", "jdbc:postgresql://127.0.0.1:5432/catasql");
        Properties props = new Properties();
        props.setProperty("user", System.getenv().getOrDefault("CATASQL_USER", "catasql"));
        props.setProperty("password", System.getenv().getOrDefault("CATASQL_PASSWORD", "pencil"));
        // Switch to named server-side statements (and binary results) on the
        // second execution instead of the fifth.
        props.setProperty("prepareThreshold", "1");

        try (Connection conn = DriverManager.getConnection(url, props)) {
            try (Statement st = conn.createStatement()) {
                try (ResultSet rs = st.executeQuery("SELECT 1")) {
                    expect(rs.next() && rs.getInt(1) == 1, "SELECT 1");
                }
                try (ResultSet rs = st.executeQuery("SELECT version()")) {
                    expect(rs.next() && rs.getString(1).contains("CataSQL"), "version()");
                }
                st.execute("CREATE TABLE java_items (id BIGINT PRIMARY KEY, name TEXT NOT NULL,"
                        + " qty INT, price DOUBLE PRECISION, ok BOOLEAN)");
            }

            try (PreparedStatement ins = conn.prepareStatement("INSERT INTO java_items VALUES (?, ?, ?, ?, ?)")) {
                for (long id = 1; id <= 3; id++) {
                    ins.setLong(1, id);
                    ins.setString(2, "item-" + id);
                    ins.setInt(3, (int) id * 10);
                    ins.setDouble(4, id + 0.5);
                    ins.setBoolean(5, id % 2 == 1);
                    expect(ins.executeUpdate() == 1, "insert " + id);
                }
                ins.setLong(1, 4);
                ins.setString(2, "nulls");
                ins.setNull(3, Types.INTEGER);
                ins.setDouble(4, Double.POSITIVE_INFINITY);
                ins.setNull(5, Types.BOOLEAN);
                expect(ins.executeUpdate() == 1, "insert nulls");

                ins.setLong(1, 1);
                ins.setString(2, "dup");
                ins.setInt(3, 0);
                ins.setDouble(4, 0);
                ins.setBoolean(5, false);
                try {
                    ins.executeUpdate();
                    throw new AssertionError("duplicate key accepted");
                } catch (SQLException e) {
                    expect("23505".equals(e.getSQLState()), "duplicate SQLSTATE " + e.getSQLState());
                }
            }

            try (PreparedStatement sel = conn.prepareStatement(
                    "SELECT id, name, qty, price, ok FROM java_items WHERE id = ?")) {
                for (long id = 1; id <= 3; id++) {
                    sel.setLong(1, id);
                    try (ResultSet rs = sel.executeQuery()) {
                        expect(rs.next(), "row " + id);
                        expect(rs.getLong(1) == id, "id");
                        expect(rs.getString(2).equals("item-" + id), "name");
                        expect(rs.getInt(3) == id * 10, "qty");
                        expect(rs.getDouble(4) == id + 0.5, "price");
                        expect(rs.getBoolean(5) == (id % 2 == 1), "ok");
                        expect(!rs.next(), "single row");
                    }
                }
                sel.setLong(1, 4);
                try (ResultSet rs = sel.executeQuery()) {
                    expect(rs.next(), "row 4");
                    rs.getInt(3);
                    expect(rs.wasNull(), "qty is NULL");
                    expect(rs.getDouble(4) == Double.POSITIVE_INFINITY, "price is Infinity");
                    rs.getBoolean(5);
                    expect(rs.wasNull(), "ok is NULL");
                }
            }

            // Driver-managed transaction.
            conn.setAutoCommit(false);
            try (PreparedStatement ins = conn.prepareStatement("INSERT INTO java_items (id, name) VALUES (?, ?)")) {
                ins.setLong(1, 5);
                ins.setString(2, "rolled back");
                ins.executeUpdate();
            }
            conn.rollback();
            conn.setAutoCommit(true);
            try (PreparedStatement sel = conn.prepareStatement("SELECT id FROM java_items WHERE id = ?")) {
                sel.setLong(1, 5);
                try (ResultSet rs = sel.executeQuery()) {
                    expect(!rs.next(), "rolled back row is visible");
                }
            }

            System.out.println("pgjdbc " + conn.getMetaData().getDriverVersion() + " ok");
        }
    }
}
