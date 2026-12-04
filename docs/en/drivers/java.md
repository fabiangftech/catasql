# Drivers — Java (JDBC)

| | |
|---|---|
| Folder | `drivers/java` |
| Build | Maven (multi-module) |
| Artifact | `io.catasql:catasql-jdbc` (group id to confirm once the domain is owned; Maven Central requires a verified namespace) |
| Driver class | `io.catasql.jdbc.Driver` |
| URL | `jdbc:catasql://host:5432/database?sslmode=require` |
| Delegate | pgjdbc 42.7.x (shaded, or as a dependency; decided in ADR 0004) |
| Java | 17+ (works with GraalVM native-image: pure Java, no JNI) |

## Layout

```text
drivers/java/
├── pom.xml                 # parent
├── jdbc/                   # catasql-jdbc
│   └── src/main/java/io/catasql/jdbc/
│       ├── Driver.java              # registers jdbc:catasql:, delegates to org.postgresql.Driver
│       ├── CataConnection.java      # extension interface (unwrap target)
│       ├── CataConnectionImpl.java
│       ├── CataSubscription.java
│       ├── CataEvent.java
│       ├── CataSQLException.java
│       ├── stream/                  # copy-both streaming client (frames, credit)
│       └── retry/                   # optional 40001 retry
├── examples/
└── conformance/            # runner for tests/conformance corpus (JUnit 5 + Testcontainers)
```

## How it works

```mermaid
classDiagram
    class Connection {
      <<interface java.sql>>
    }
    class PGConnection {
      <<interface pgjdbc>>
    }
    class CataConnection {
      <<interface>>
      +publish(topic, key, payload) long
      +subscribe(name, SubscribeOptions) CataSubscription
      +ack(CataEvent) void
      +nack(CataEvent, Duration) void
      +evaluate(ruleset, Map) Object
      +signal(workflow, key, event, Map) void
    }
    class CataSubscription {
      <<AutoCloseable>>
      +poll(Duration) List~CataEvent~
      +publisher() Flow.Publisher~CataEvent~
      +seek(partition, offset) void
      +close() void
    }
    Connection <|-- CataConnection
    CataConnection ..> PGConnection : delegates
    CataConnection --> CataSubscription
```

## Usage

```java
try (Connection conn = DriverManager.getConnection(
        "jdbc:catasql://localhost:5432/retail", "app", secret)) {

    // Plain JDBC works unchanged
    try (PreparedStatement ps = conn.prepareStatement(
            "UPDATE products SET price = ? WHERE sku = ?")) {
        ps.setBigDecimal(1, new BigDecimal("459990"));
        ps.setString(2, "SKU-100");
        ps.executeUpdate();
    }

    // CataSQL extensions
    CataConnection cata = conn.unwrap(CataConnection.class);
    cata.publish("price_events", "SKU-100", Map.of("event_type", "PriceChanged"));
}
```

### Subscribe with transactional ACK

```java
// Dedicated connection for the stream (NOT from the transactional pool)
try (Connection streamConn = dataSource.getConnection();
     CataSubscription sub = streamConn.unwrap(CataConnection.class)
         .subscribe("pricing_subscription", SubscribeOptions.builder()
             .consumerGroup("pricing-service").maxInFlight(500).build())) {

    while (running) {
        for (CataEvent ev : sub.poll(Duration.ofSeconds(1))) {
            try (Connection tx = pool.getConnection()) {
                tx.setAutoCommit(false);
                applyBusinessLogic(tx, ev);
                tx.unwrap(CataConnection.class).ack(ev);   // same transaction
                tx.commit();
            }
        }
    }
}
```

### Reactive (`java.util.concurrent.Flow`)

```java
sub.publisher().subscribe(new Flow.Subscriber<>() {
    Flow.Subscription s;
    public void onSubscribe(Flow.Subscription s) { this.s = s; s.request(100); }
    public void onNext(CataEvent ev) { handle(ev); ev.ack(); s.request(1); }
    public void onError(Throwable t) { log.error("stream failed", t); }
    public void onComplete() { }
});
```

## Errors

```java
catch (SQLException e) {
    if ("40001".equals(e.getSQLState())) { /* retry */ }
    e.unwrap(CataSQLException.class).getCataCode(); // e.g. "CQ011"
}
```

## Compatibility notes

- Spring `DataSource`, HikariCP, jOOQ, Hibernate (with `PostgreSQLDialect`) and Flyway work through the delegate. They are certified by the conformance suite as each `pg_catalog` level lands.
- DBeaver/DataGrip: a "CataSQL" driver entry is published with the JAR. Until then, the stock PostgreSQL entry works for basic SQL.
