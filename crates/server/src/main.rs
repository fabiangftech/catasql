//! `catasqld`: the CataSQL server binary. It is the only crate that wires
//! every engine component together.

fn main() {
    println!(
        "catasqld {} (v0.1 in progress: storage and transaction layers first)",
        catasql_core::VERSION
    );
}
