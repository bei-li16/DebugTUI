use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "../../../build.rs"]
mod build;

#[test]
fn embedded_declarations_match_source_toml() {
    macro_rules! source {
        ($name:literal) => {
            (
                $name,
                include_str!(concat!("../../../profiles/registers/", $name, ".toml")),
            )
        };
    }
    for (name, text) in [
        source!("cortex-r52"),
        source!("cortex-r52+"),
        source!("cortex-m3"),
        source!("cortex-m4"),
        source!("cortex-m7"),
        source!("armv7m-common"),
    ] {
        let packed = embedded(name).unwrap();
        assert_eq!(packed.source_len(), text.len());
        let Input::Embedded { payload, .. } = packed else {
            unreachable!();
        };
        assert_eq!(
            payload.first(),
            Some(&b'J'),
            "{name}: expected compact data"
        );
        let expected = Input::Toml(text).decode(name).unwrap();
        let actual = packed.decode(name).unwrap();
        // Both are input-only and are deliberately omitted on serialization.
        assert_eq!(actual.extends, expected.extends, "{name}");
        assert_eq!(actual.registers.len(), expected.registers.len(), "{name}");
        assert!(
            actual
                .registers
                .iter()
                .zip(&expected.registers)
                .all(|(a, b)| { a.override_definition == b.override_definition }),
            "{name}: register overrides differ"
        );
        assert!(
            serde_json::to_value(&actual).unwrap() == serde_json::to_value(&expected).unwrap(),
            "{name}: declarations differ"
        );
    }
}

#[test]
fn compiled_declarations_do_not_change_external_format_or_source_limits() {
    let input = embedded("cortex-m3").unwrap();
    let Input::Embedded { payload, .. } = input else {
        unreachable!();
    };
    declarations(input, "builtin:cortex-m3").unwrap();
    let json = std::str::from_utf8(payload.strip_prefix(b"J").unwrap()).unwrap();
    assert!(
        Catalogue::parse(json).is_err(),
        "external inputs must still be TOML"
    );

    let oversized = Input::Embedded {
        name: "oversized fixture",
        payload: b"J{}",
        source_bytes: MAX_CATALOGUE_BYTES as usize + 1,
    };
    let error = Loader::default()
        .resolve(oversized, "builtin:oversized fixture".into(), None)
        .unwrap_err();
    assert!(error.contains("exceeds 4 MiB"), "{error}");
    let mut loader = Loader {
        bytes: MAX_GRAPH_BYTES - input.source_len() + 1,
        ..Loader::default()
    };
    let error = loader
        .resolve(input, "builtin:cortex-m3".into(), None)
        .unwrap_err();
    assert!(error.contains("graph exceeds resource limits"), "{error}");
}

#[test]
fn embedded_fallback_preserves_toml_only_declaration_forms() {
    for (name, access, reset, expected) in [
        ("fixture-wide", "\"ro\"", "0xffffffffffffffff", u64::MAX),
        ("fixture-unit-table", "{ ro = {} }", "0", 0),
        ("fixture-unit-array", "{ ro = [] }", "0", 0),
    ] {
        let text = format!(
            "version=1\ncpu='fixture'\narchitecture='fixture'\n\
             [[groups]]\nid='core'\nname='core'\n\
             [[registers]]\nid='r0'\nname='R0'\ngroup='core'\nbits=64\n\
             access={access}\nreset={reset}\nreader={{kind='gdb',name='r0'}}\n"
        );
        let written = build::encode_declarations(&text);
        assert_eq!(written.strip_prefix(b"T"), Some(text.as_bytes()));
        let label = format!("builtin:{name}");
        let resolved = Loader::default()
            .resolve(
                Input::Embedded {
                    name,
                    payload: &written,
                    source_bytes: text.len(),
                },
                label.clone(),
                None,
            )
            .unwrap();
        let register = resolved.register("r0").unwrap();
        assert_eq!(register.access, Access::Ro);
        assert_eq!(register.reset, Some(expected));
        assert_eq!(
            register.definition_origin.as_ref().unwrap().declared_in,
            label
        );
    }
}

fn fixture() -> PathBuf {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "debugtui-inheritance-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    root
}
fn header(cpu: &str, parents: &str) -> String {
    format!(
        "version=2\ncpu='{cpu}'\narchitecture='armv7-m'\nextends=[{parents}]\n[meta]\ndocument='Fixture manual'\nversion='test-1'\nnumber='TEST'\n"
    )
}
fn register(id: &str, replace: bool) -> String {
    format!(
        "[[registers]]\nid='{id}'\noverride={replace}\nname='{id}'\ngroup='core'\nbits=32\naccess='ro'\nreader={{kind='gdb',name='r0'}}\nsource={{section='test',page=1}}\nconfidence='high'\n"
    )
}
fn base() -> String {
    header("base", "") + "[[groups]]\nid='core'\nname='Core'\n" + &register("r0", false)
}

#[test]
fn parsed_declarations_never_cache_file_origins_parent_contents_or_mutated_results() {
    let root = fixture();
    let parent = root.join("base.toml");
    let first = root.join("first.toml");
    let second = root.join("second.toml");
    let original = base();
    fs::write(&parent, &original).unwrap();
    let child = header("leaf", "'base'");
    fs::write(&first, &child).unwrap();
    fs::write(&second, &child).unwrap();
    let mut a = Catalogue::load(&first).unwrap();
    a.registers[0].bits = 8;
    let b = Catalogue::load(&second).unwrap();
    assert_eq!(b.registers[0].bits, 32);
    assert!(
        b.registers[0]
            .definition_origin
            .as_ref()
            .unwrap()
            .inheritance[0]
            .ends_with("second.toml")
    );
    assert!(
        b.registers[0]
            .definition_origin
            .as_ref()
            .unwrap()
            .declared_in
            .ends_with("base.toml")
    );

    let modified = fs::metadata(&parent).unwrap().modified().unwrap();
    let replacement = original.replace("bits=32", "bits=64");
    assert_eq!(original.len(), replacement.len());
    fs::write(&parent, &replacement).unwrap();
    fs::File::options()
        .write(true)
        .open(&parent)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
    assert_eq!(Catalogue::load(&first).unwrap().registers[0].bits, 64);

    fs::write(&parent, original.replace("extends=[]", "extends=['first']")).unwrap();
    assert!(Catalogue::load(&first).unwrap_err().contains("cycle"));
}

#[test]
fn discovery_inherits_and_rejects_missing_fields_duplicate_facts_and_unsafe_sources() {
    let root = fixture();
    let discovery = "[discovery]\nregisters=['r0']\n[[discovery.rules]]\nfact='fixture.present'\ndescription='Read-only identity evidence'\nrequires=[{reg='r0',field='ID',op='eq',value=1}]\n";
    let parent = base().replace("[meta]", &(discovery.to_owned() + "[meta]"))
        + "[[registers.fields]]\nname='ID'\nsegments=[{offset=0,width=8}]\n";
    fs::write(root.join("base.toml"), parent).unwrap();
    let child = header("child", "'base'");
    fs::write(root.join("child.toml"), &child).unwrap();
    let loaded = Catalogue::load(&root.join("child.toml")).unwrap();
    assert_eq!(loaded.discovery.registers, ["r0"]);
    assert_eq!(loaded.discovery.rules.len(), 1);
    assert_eq!(
        Catalogue::parse(&toml::to_string(&loaded).unwrap())
            .unwrap()
            .discovery
            .rules
            .len(),
        1
    );
    fs::write(
        root.join("child.toml"),
        child.replace("[meta]", &(discovery.to_owned() + "[meta]")),
    )
    .unwrap();
    assert!(
        Catalogue::load(&root.join("child.toml"))
            .unwrap_err()
            .contains("Ambiguous inherited")
    );
    for mode in 0..4 {
        let mut bad = loaded.clone();
        match mode {
            0 => bad.discovery.rules[0].requires[0].field = "missing".into(),
            1 => bad.registers[0].read_side_effect = true,
            2 => bad.discovery.rules[0].requires.clear(),
            3 => bad.discovery.registers.push("missing".into()),
            _ => unreachable!(),
        }
        assert!(bad.validate().is_err());
    }
}

#[test]
fn catalogue_inheritance_resolves_files_named_parents_origins_and_flattened_roundtrip() {
    let root = fixture();
    let before = base();
    fs::write(root.join("base.toml"), &before).unwrap();
    fs::write(
        root.join("middle.toml"),
        header("middle", "'base'") + &register("r1", false),
    )
    .unwrap();
    fs::write(
        root.join("leaf.toml"),
        header("leaf", "'middle.toml'") + &register("r2", false),
    )
    .unwrap();
    let loaded = Catalogue::load(&root.join("leaf.toml")).unwrap();
    assert_eq!(loaded.cpu, "leaf");
    assert_eq!(
        loaded
            .registers
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["r0", "r1", "r2"]
    );
    let inherited = loaded.register("r0").unwrap();
    assert_eq!(
        inherited
            .definition_origin
            .as_ref()
            .unwrap()
            .inheritance
            .len(),
        3
    );
    assert!(
        inherited
            .definition_origin
            .as_ref()
            .unwrap()
            .declared_in
            .ends_with("base.toml")
    );
    assert_eq!(
        inherited.source.as_ref().unwrap().document,
        "Fixture manual"
    );
    assert_eq!(inherited.source.as_ref().unwrap().number, "TEST");
    assert_eq!(inherited.confidence, metadata::Confidence::High);
    let roundtrip = Catalogue::parse(&toml::to_string(&loaded).unwrap()).unwrap();
    assert_eq!(roundtrip.registers.len(), 3);
    assert_eq!(
        roundtrip
            .register("r0")
            .unwrap()
            .definition_origin
            .as_ref()
            .unwrap()
            .declared_in,
        "inline"
    );
    assert_eq!(fs::read_to_string(root.join("base.toml")).unwrap(), before);
}

#[test]
fn catalogue_inheritance_requires_complete_explicit_override_and_preserves_declared_source() {
    let root = fixture();
    fs::write(root.join("base.toml"), base()).unwrap();
    let file = root.join("leaf.toml");
    fs::write(&file, header("leaf", "'base'") + &register("r0", false)).unwrap();
    assert!(
        Catalogue::load(&file)
            .unwrap_err()
            .contains("requires override = true")
    );
    let replacement = register("r0", true)
        .replace("page=1", "page=2")
        .replace("name='r0'", "name='changed'");
    fs::write(&file, header("leaf", "'base'") + &replacement).unwrap();
    let loaded = Catalogue::load(&file).unwrap();
    let changed = loaded.register("r0").unwrap();
    assert_eq!(changed.name, "changed");
    assert_eq!(changed.source.as_ref().unwrap().page, Some(2));
    assert!(
        changed
            .definition_origin
            .as_ref()
            .unwrap()
            .overrides
            .as_ref()
            .unwrap()
            .ends_with("base.toml")
    );
    assert!(
        changed
            .definition_origin
            .as_ref()
            .unwrap()
            .declared_in
            .ends_with("leaf.toml")
    );
    assert_eq!(loaded.registers.len(), 1);
    fs::write(&file, header("leaf", "'base'") + &register("r9", true)).unwrap();
    assert!(
        Catalogue::load(&file)
            .unwrap_err()
            .contains("no inherited definition")
    );
    let incomplete = replacement.replace("bits=32\n", "");
    fs::write(&file, header("leaf", "'base'") + &incomplete).unwrap();
    assert!(Catalogue::load(&file).unwrap_err().contains("bits"));
}

#[test]
fn catalogue_inheritance_rejects_missing_cycles_depth_and_duplicate_local_definitions() {
    let root = fixture();
    let leaf = root.join("leaf.toml");
    for parent in ["'missing'", "'./missing.toml'"] {
        fs::write(&leaf, header("leaf", parent)).unwrap();
        assert!(Catalogue::load(&leaf).is_err());
    }
    fs::write(&leaf, header("leaf", "'base'")).unwrap();
    fs::write(root.join("base.toml"), header("base", "'./leaf.toml'")).unwrap();
    assert!(Catalogue::load(&leaf).unwrap_err().contains("cycle"));
    fs::write(root.join("base.toml"), base()).unwrap();
    fs::write(root.join("middle.toml"), header("middle", "'base'")).unwrap();
    fs::write(&leaf, header("leaf", "'middle'")).unwrap();
    assert!(Catalogue::load(&leaf).is_ok());
    fs::write(root.join("too-deep.toml"), header("too-deep", "'leaf'")).unwrap();
    assert!(
        Catalogue::load(&root.join("too-deep.toml"))
            .unwrap_err()
            .contains("3 layers")
    );
    assert!(
        Catalogue::parse(&(base() + &register("r0", false)))
            .unwrap_err()
            .contains("duplicate local register")
    );
    assert!(
        Catalogue::parse(&(base() + "[[groups]]\nid='core'\nname='Core'\n"))
            .unwrap_err()
            .contains("duplicate local group")
    );
    assert!(
        Catalogue::parse(&header("inline", "'./base.toml'"))
            .unwrap_err()
            .contains("declaring catalogue file")
    );
}

#[test]
fn catalogue_inheritance_rejects_ambiguous_parents_group_conflicts_and_broken_local_overrides() {
    let root = fixture();
    fs::write(root.join("first.toml"), base()).unwrap();
    fs::write(root.join("second.toml"), base()).unwrap();
    let leaf = root.join("leaf.toml");
    fs::write(&leaf, header("leaf", "'first','second'")).unwrap();
    assert!(
        Catalogue::load(&leaf)
            .unwrap_err()
            .contains("ambiguous parent register")
    );
    fs::write(&leaf, header("leaf", "'first','first'")).unwrap();
    assert!(
        Catalogue::load(&leaf)
            .unwrap_err()
            .contains("distinct parents")
    );
    fs::write(
        &leaf,
        header("leaf", "'first'") + "[[groups]]\nid='core'\nname='Different'\n",
    )
    .unwrap();
    assert!(
        Catalogue::load(&leaf)
            .unwrap_err()
            .contains("conflicting group")
    );
    // Existing malformed local named parents must not silently select an embedded one.
    fs::write(root.join("cortex-m4.toml"), "not TOML").unwrap();
    fs::write(
        &leaf,
        "version=1\ncpu='leaf'\narchitecture='armv7-m'\nextends=['cortex-m4']\n",
    )
    .unwrap();
    assert!(Catalogue::load(&leaf).is_err());
    let embedded =
        Catalogue::parse("version=1\ncpu='leaf'\narchitecture='armv7-m'\nextends=['cortex-m4']\n")
            .unwrap();
    assert!(
        embedded
            .register("r0")
            .unwrap()
            .definition_origin
            .as_ref()
            .unwrap()
            .declared_in
            .starts_with("builtin:armv7m-common")
    );
}

#[test]
fn catalogue_metadata_validates_source_reset_confidence_and_hardware_evidence() {
    let valid = base();
    for malformed in [
        valid.replace("source={section='test',page=1}\n", ""),
        valid.replace("page=1", "page=0"),
        valid.replace("page=1", "page=1,unknown=true"),
        valid.replace("version='test-1'", "version=''"),
        valid.replace("confidence='high'", "confidence='guessed'"),
        valid.replace("confidence='high'", "confidence='verified'"),
        valid.replace("confidence='high'", "reset=0x100000000\nconfidence='high'"),
    ] {
        assert!(Catalogue::parse(&malformed).is_err(), "{malformed}");
    }
    let known =
        Catalogue::parse(&valid.replace("confidence='high'", "reset=0x1234\nconfidence='medium'"))
            .unwrap();
    assert_eq!(known.register("r0").unwrap().reset, Some(0x1234));
    assert!(
        known
            .register("r0")
            .unwrap()
            .definition_details()
            .join("\n")
            .contains("Reset: 0x1234")
    );
    let source_line = Catalogue::parse(&valid.replace(
        "page=1",
        "line=123,url='https://example.org/pinned/header.h'",
    ))
    .unwrap();
    assert_eq!(
        source_line
            .register("r0")
            .unwrap()
            .source
            .as_ref()
            .unwrap()
            .line,
        Some(123)
    );
    let verified = valid.replace("confidence='high'", "confidence='verified'\nverification={date='2026-10-06',board='fixture only',firmware='fixture',report='test report'}");
    assert!(Catalogue::parse(&verified).is_ok());
    assert!(Catalogue::parse(&verified.replace("2026-10-06", "2026-02-30")).is_err());
    assert!(Catalogue::parse(&verified.replace("firmware='fixture'", "firmware=''")).is_err());
    let legacy = valid
        .replace("version=2", "version=1")
        .replace("source={section='test',page=1}\n", "")
        .replace("confidence='high'\n", "");
    let legacy = Catalogue::parse(&legacy).unwrap();
    let old = legacy.register("r0").unwrap();
    assert!(old.reset.is_none() && old.source.is_none());
    assert_eq!(old.confidence, metadata::Confidence::Unknown);
    assert!(
        old.definition_details()
            .join("\n")
            .contains("Manual source: Unknown")
    );
}

#[test]
fn catalogue_representative_definitions_preserve_fields_conditions_side_effects_and_sources() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("profiles/registers/examples");
    let catalogue = Catalogue::load(&root.join("r52-source-sample.toml")).unwrap();
    assert_eq!(catalogue.registers.len(), 5);
    assert!(catalogue.registers.iter().all(|r| r.source.is_some()
        && r.confidence != metadata::Confidence::Verified
        && r.writer.is_none()
        && r.reset.is_none()));
    let midr = catalogue.register("midr").unwrap();
    assert_eq!(midr.fields.len(), 5);
    let part = midr.fields.iter().find(|f| f.name == "PartNum").unwrap();
    assert_eq!(
        part.extract(&RawValue::parse("0x411fd135", 32).unwrap())
            .unwrap()
            .hex,
        "0xd13"
    );
    let mpu = catalogue.register("prbar0").unwrap();
    assert_eq!(
        catalogue.implementation(mpu, &BTreeMap::new()).0,
        Implementation::Unknown
    );
    assert_eq!(
        catalogue
            .implementation(mpu, &BTreeMap::from([("mpu.el1.regions".into(), 0)]))
            .0,
        Implementation::No
    );
    assert_eq!(
        catalogue
            .implementation(mpu, &BTreeMap::from([("mpu.el1.regions".into(), 16)]))
            .0,
        Implementation::Yes
    );
    let sticky = catalogue.register("edprsr").unwrap();
    assert!(sticky.read_side_effect && sticky.fields_missing);
    assert_eq!(catalogue.read_policy(sticky), (true, true));
    assert!(!catalogue.automatic_read(
        sticky,
        &BTreeMap::from([("debug_external.present".into(), 1)])
    ));
    let alias = catalogue.register("midr_partnum").unwrap();
    assert_eq!(
        catalogue
            .read_dependencies(alias)
            .unwrap()
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["midr_partnum", "midr"]
    );
    assert!(
        midr.definition_origin
            .as_ref()
            .unwrap()
            .declared_in
            .ends_with("r52-source-common.toml")
    );
    assert!(
        mpu.definition_origin
            .as_ref()
            .unwrap()
            .overrides
            .as_ref()
            .unwrap()
            .ends_with("r52-source-common.toml")
    );
    assert_eq!(sticky.source.as_ref().unwrap().version, "M.b");
    assert_eq!(sticky.source.as_ref().unwrap().page, Some(15261));
    assert!(catalogue.confidence_summary().contains("high 4"));
    assert!(catalogue.confidence_summary().contains("medium 1"));
}

#[test]
fn catalogue_inheritance_bounds_wide_graphs_and_does_not_trust_serialized_origin() {
    let root = fixture();
    let leaf = root.join("leaf.toml");
    for parent in 0..4 {
        let mut names = Vec::new();
        for grand in 0..4 {
            let name = format!("p{parent}g{grand}");
            fs::write(root.join(format!("{name}.toml")), header(&name, "")).unwrap();
            names.push(format!("'{name}'"));
        }
        fs::write(
            root.join(format!("p{parent}.toml")),
            header(&format!("p{parent}"), &names.join(",")),
        )
        .unwrap();
    }
    fs::write(&leaf, header("leaf", "'p0','p1','p2','p3'")).unwrap();
    assert!(
        Catalogue::load(&leaf)
            .unwrap_err()
            .contains("resource limits")
    );
    let serialized =
        base() + "[registers.definition_origin]\ndeclared_in='FORGED'\ninheritance=['FORGED']\n";
    assert!(
        Catalogue::parse(&serialized)
            .unwrap_err()
            .contains("definition_origin")
    );
}
