# Drivers — Java (JDBC)

| | |
|---|---|
| Carpeta | `drivers/java` |
| Build | Maven (multimódulo) |
| Artefacto | `io.catasql:catasql-jdbc` (group id por confirmar una vez que se tenga el dominio; Maven Central exige un namespace verificado) |
| Clase del driver | `io.catasql.jdbc.Driver` |
| URL | `jdbc:catasql://host:5432/database?sslmode=require` |
| Delegado | pgjdbc 42.7.x (shaded o como dependencia; se decide en el ADR 0004) |
| Java | 17+ (funciona con GraalVM native-image: Java puro, sin JNI) |

## Estructura

```text
drivers/java/
├── pom.xml                 # padre
├── jdbc/                   # catasql-jdbc
│   └── src/main/java/io/catasql/jdbc/
│       ├── Driver.java              # registra jdbc:catasql:, delega en org.postgresql.Driver
│       ├── CataConnection.java      # interfaz de extensión (destino de unwrap)
│       ├── CataConnectionImpl.java
│       ├── CataSubscription.java
│       ├── CataEvent.java
│       ├── CataSQLException.java
│       ├── stream/                  # cliente de streaming copy-both (frames, créditos)
│       └── retry/                   # reintento opcional de 40001
├── examples/
└── conformance/            # runner del corpus tests/conformance (JUnit 5 + Testcontainers)
```

## Cómo funciona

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
    CataConnection ..> PGConnection : delega
    CataConnection --> CataSubscription
```

## Uso

```java
try (Connection conn = DriverManager.getConnection(
        "jdbc:catasql://localhost:5432/retail", "app", secret)) {

    // JDBC simple funciona sin cambios
    try (PreparedStatement ps = conn.prepareStatement(
            "UPDATE products SET price = ? WHERE sku = ?")) {
        ps.setBigDecimal(1, new BigDecimal("459990"));
        ps.setString(2, "SKU-100");
        ps.executeUpdate();
    }

    // Extensiones de CataSQL
    CataConnection cata = conn.unwrap(CataConnection.class);
    cata.publish("price_events", "SKU-100", Map.of("event_type", "PriceChanged"));
}
```

### Suscripción con ACK transaccional

```java
// Conexión dedicada para el stream (NO del pool transaccional)
try (Connection streamConn = dataSource.getConnection();
     CataSubscription sub = streamConn.unwrap(CataConnection.class)
         .subscribe("pricing_subscription", SubscribeOptions.builder()
             .consumerGroup("pricing-service").maxInFlight(500).build())) {

    while (running) {
        for (CataEvent ev : sub.poll(Duration.ofSeconds(1))) {
            try (Connection tx = pool.getConnection()) {
                tx.setAutoCommit(false);
                applyBusinessLogic(tx, ev);
                tx.unwrap(CataConnection.class).ack(ev);   // misma transacción
                tx.commit();
            }
        }
    }
}
```

### Reactivo (`java.util.concurrent.Flow`)

```java
sub.publisher().subscribe(new Flow.Subscriber<>() {
    Flow.Subscription s;
    public void onSubscribe(Flow.Subscription s) { this.s = s; s.request(100); }
    public void onNext(CataEvent ev) { handle(ev); ev.ack(); s.request(1); }
    public void onError(Throwable t) { log.error("stream failed", t); }
    public void onComplete() { }
});
```

## Errores

```java
catch (SQLException e) {
    if ("40001".equals(e.getSQLState())) { /* reintentar */ }
    e.unwrap(CataSQLException.class).getCataCode(); // p. ej. "CQ011"
}
```

## Notas de compatibilidad

- Spring `DataSource`, HikariCP, jOOQ, Hibernate (con `PostgreSQLDialect`) y Flyway funcionan a través del delegado. La suite de conformidad los certifica a medida que se incorpora cada nivel de `pg_catalog`.
- DBeaver/DataGrip: junto con el JAR se publica una entrada de driver "CataSQL". Mientras tanto, la entrada estándar de PostgreSQL funciona para SQL básico.
