pub(crate) fn encode_declarations(source: &str) -> Vec<u8> {
    fn compact_table(table: &toml::Table) -> bool {
        use toml::Value;
        fn plain(value: &Value) -> bool {
            match value {
                Value::Datetime(_) => false,
                Value::Float(number) => number.is_finite(),
                Value::Table(table) => compact_table(table),
                Value::Array(values) => values.iter().all(plain),
                _ => true,
            }
        }
        // TOML can use a singleton table with an empty payload for a unit
        // enum, or indexed table keys for a tuple. JSON decodes those differently.
        if table.len() == 1
            && (matches!(table.values().next(), Some(Value::Array(values)) if values.is_empty())
                || matches!(table.values().next(), Some(Value::Table(values)) if values.is_empty()))
        {
            return false;
        }
        !table.keys().any(|key| key.parse::<usize>().is_ok()) && table.values().all(plain)
    }

    let compact = (|| {
        // The untyped TOML table cannot represent every value accepted by the
        // typed catalogue decoder (for example, integers above i64::MAX).
        let table: toml::Table = toml::from_str(source.trim_start_matches('\u{feff}')).ok()?;
        if !compact_table(&table) {
            return None;
        }
        let compact = serde_json::to_vec(&table).ok()?;
        let restored: toml::Table = serde_json::from_slice(&compact).ok()?;
        (restored == table).then_some(compact)
    })();
    // Embed one representation, not both. Keep the original bytes whenever
    // the compact encoding cannot safely represent the declarations.
    let (format, bytes) = match &compact {
        Some(json) => (b'J', json.as_slice()),
        None => (b'T', source.as_bytes()),
    };
    let mut payload = Vec::with_capacity(1 + bytes.len());
    payload.push(format);
    payload.extend_from_slice(bytes);
    payload
}

#[cfg(not(test))]
fn main() {
    use std::{env, fs, path::PathBuf};

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"));
    // Keep the checked-in TOML as the source of truth, including input-only
    // inheritance and overrides. The runtime resolves and validates the model.
    for name in [
        "cortex-r52",
        "cortex-r52+",
        "cortex-m3",
        "cortex-m4",
        "cortex-m7",
        "armv7m-common",
    ] {
        let path = format!("profiles/registers/{name}.toml");
        println!("cargo:rerun-if-changed={path}");
        let source = fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
        fs::write(
            out.join(format!("{name}.catalogue")),
            encode_declarations(&source),
        )
        .unwrap_or_else(|error| panic!("{path}: cannot emit declarations: {error}"));
    }
}
