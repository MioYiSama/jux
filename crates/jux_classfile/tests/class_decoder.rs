//! Classfile version gates and ABI sensitivity to semantic declarations.

use jux_base::SpecChannel;
use jux_classfile::{
    abi::compute_class_public_abi,
    attributes::ConstantValue,
    classfile::{ClassfileError, decode_class},
    signature::SignatureKind,
};

fn u16be(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn u32be(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn utf(out: &mut Vec<u8>, v: &[u8]) {
    out.push(1);
    u16be(
        out,
        u16::try_from(v.len()).expect("fixture UTF-8 length fits u16"),
    );
    out.extend_from_slice(v);
}
fn class(constant: u32, private: u32) -> Vec<u8> {
    let mut b = Vec::new();
    u32be(&mut b, 0xcafe_babe);
    u16be(&mut b, 0);
    u16be(&mut b, 65);
    u16be(&mut b, 14);
    utf(&mut b, b"pkg/Test");
    b.push(7);
    u16be(&mut b, 1);
    utf(&mut b, b"java/lang/Object");
    b.push(7);
    u16be(&mut b, 3);
    utf(&mut b, b"value");
    utf(&mut b, b"I");
    utf(&mut b, b"ConstantValue");
    b.push(3);
    u32be(&mut b, constant);
    utf(&mut b, b"secret");
    b.push(3);
    u32be(&mut b, private);
    utf(&mut b, b"Signature");
    utf(&mut b, b"Ljava/lang/Object;");
    utf(&mut b, b"unused");
    u16be(&mut b, 0x21);
    u16be(&mut b, 2);
    u16be(&mut b, 4);
    u16be(&mut b, 0);
    u16be(&mut b, 2);
    for (flags, name, index) in [(0x19, 5, 8), (0x1a, 9, 10)] {
        u16be(&mut b, flags);
        u16be(&mut b, name);
        u16be(&mut b, 6);
        u16be(&mut b, 1);
        u16be(&mut b, 7);
        u32be(&mut b, 2);
        u16be(&mut b, index);
    }
    u16be(&mut b, 0);
    u16be(&mut b, 1);
    u16be(&mut b, 11);
    u32be(&mut b, 2);
    u16be(&mut b, 12);
    b
}
fn string_class(value: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    u32be(&mut b, 0xcafe_babe);
    u16be(&mut b, 0);
    u16be(&mut b, 65);
    u16be(&mut b, 13);
    utf(&mut b, b"Test");
    b.push(7);
    u16be(&mut b, 1);
    utf(&mut b, b"java/lang/Object");
    b.push(7);
    u16be(&mut b, 3);
    utf(&mut b, b"value");
    utf(&mut b, b"Ljava/lang/String;");
    utf(&mut b, b"ConstantValue");
    utf(&mut b, value);
    b.push(8);
    u16be(&mut b, 8);
    utf(&mut b, b"RuntimeVisibleAnnotations");
    utf(&mut b, b"LAnn;");
    utf(&mut b, b"value");
    u16be(&mut b, 0x21);
    u16be(&mut b, 2);
    u16be(&mut b, 4);
    u16be(&mut b, 0);
    u16be(&mut b, 1);
    u16be(&mut b, 0x19);
    u16be(&mut b, 5);
    u16be(&mut b, 6);
    u16be(&mut b, 1);
    u16be(&mut b, 7);
    u32be(&mut b, 2);
    u16be(&mut b, 9);
    u16be(&mut b, 0);
    u16be(&mut b, 1);
    u16be(&mut b, 10);
    u32be(&mut b, 11);
    u16be(&mut b, 1);
    u16be(&mut b, 11);
    u16be(&mut b, 1);
    u16be(&mut b, 12);
    b.push(b's');
    u16be(&mut b, 8);
    b
}

#[test]
fn string_constants_keep_unpaired_units() {
    use jux_classfile::attributes::ElementValue;
    use std::borrow::Cow;
    let cases: &[(&[u8], ConstantValue<'_>)] = &[
        (b"ascii", ConstantValue::String(Cow::Borrowed("ascii"))),
        (&[0xc0, 0x80], ConstantValue::String(Cow::Borrowed("\0"))),
        (
            &[0xef, 0xbf, 0xbd],
            ConstantValue::String(Cow::Borrowed("\u{fffd}")),
        ),
        (
            &[0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80],
            ConstantValue::String(Cow::Borrowed("\u{1f600}")),
        ),
        (
            &[0xed, 0xa0, 0x80],
            ConstantValue::StringUtf16(vec![0xd800]),
        ),
        (
            &[0xed, 0xb0, 0x80],
            ConstantValue::StringUtf16(vec![0xdc00]),
        ),
        (
            &[b'a', 0xed, 0xa0, 0x80, b'z'],
            ConstantValue::StringUtf16(vec![97, 0xd800, 122]),
        ),
    ];
    let mut fingerprints = Vec::new();
    for (raw, expected) in cases {
        let bytes = string_class(raw);
        let parsed = decode_class(&bytes, &SpecChannel::Stable).expect("valid string constant");
        let actual = parsed.fields[0]
            .attributes
            .constant_value
            .as_ref()
            .expect("field constant");
        assert_eq!(actual, expected);
        if *raw == b"ascii" {
            assert!(matches!(actual, ConstantValue::String(Cow::Borrowed(_))));
        }
        let element = &parsed.attributes.visible_annotations[0].elements[0].1;
        assert_eq!(element, &ElementValue::Constant(b's', expected.clone()));
        let digest = compute_class_public_abi(&bytes, &SpecChannel::Stable).expect("fingerprint");
        assert!(!fingerprints.contains(&digest));
        fingerprints.push(digest);
    }
    assert_eq!(
        fingerprints[0],
        compute_class_public_abi(&string_class(b"ascii"), &SpecChannel::Stable)
            .expect("fingerprint")
    );
    for invalid in [
        &[0xed, 0xa0][..],
        &[0xed, 0x20, 0x80],
        &[0xc1, 0x81],
        &[0xf0, 0x9f, 0x98, 0x80],
    ] {
        assert!(
            decode_class(&string_class(invalid), &SpecChannel::Stable).is_err(),
            "accepted {invalid:x?}"
        );
    }
    let temp = tempfile::tempdir().expect("temporary Java fixture");
    let source = temp.path().join("Example.java");
    std::fs::write(&source, r#"import java.lang.annotation.*; @Retention(RetentionPolicy.RUNTIME) @interface A { String value(); } @A("\uD800") public class Example { public static final String VALUE = "\uD800"; }"#).expect("write Java fixture");
    let javac = std::env::var_os("JAVA_HOME").map_or_else(
        || std::path::PathBuf::from("javac"),
        |home| std::path::Path::new(&home).join("bin").join("javac"),
    );
    let output = std::process::Command::new(javac)
        .args(["--release", "8", "-d"])
        .arg(temp.path())
        .arg(source)
        .output()
        .expect("run javac");
    assert!(
        output.status.success(),
        "javac: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = std::fs::read(temp.path().join("Example.class")).expect("compiled class");
    let parsed = decode_class(&bytes, &SpecChannel::Stable).expect("compiled class decodes");
    let expected = ConstantValue::StringUtf16(vec![0xd800]);
    assert_eq!(
        parsed.fields[0].attributes.constant_value,
        Some(expected.clone())
    );
    assert_eq!(
        parsed.attributes.visible_annotations[0].elements[0].1,
        ElementValue::Constant(b's', expected)
    );
}

#[test]
fn container_abi_tracks_logical_lookup_paths() {
    use std::io::Write;

    let first = tempfile::tempdir().expect("first root");
    let second = tempfile::tempdir().expect("second root");
    for root in [first.path(), second.path()] {
        std::fs::create_dir(root.join("pkg")).expect("package directory");
        std::fs::write(root.join("pkg/Test.class"), class(42, 1)).expect("class fixture");
    }
    let fingerprint =
        jux_classfile::abi::compute_dir_public_abi(first.path(), &SpecChannel::Stable)
            .expect("first fingerprint");
    assert_eq!(
        fingerprint,
        jux_classfile::abi::compute_dir_public_abi(second.path(), &SpecChannel::Stable)
            .expect("second fingerprint")
    );
    std::fs::rename(
        second.path().join("pkg/Test.class"),
        second.path().join("pkg/Other.class"),
    )
    .expect("rename class");
    assert_ne!(
        fingerprint,
        jux_classfile::abi::compute_dir_public_abi(second.path(), &SpecChannel::Stable)
            .expect("renamed fingerprint")
    );

    let jar_fingerprint = |entries: &[(&str, &[u8])], release| {
        let temp = tempfile::NamedTempFile::new().expect("temporary jar");
        let mut zip = zip::ZipWriter::new(temp.reopen().expect("jar file"));
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in entries {
            zip.start_file(*name, options).expect("jar entry");
            zip.write_all(bytes).expect("jar bytes");
        }
        zip.finish().expect("finish jar");
        let jar = jux_classfile::zip_index::JarArchive::open(temp.path()).expect("open jar");
        jux_classfile::abi::compute_jar_public_abi(
            &jar,
            jux_base::ReleaseTarget::try_new(release).expect("release"),
            &SpecChannel::Stable,
        )
        .expect("jar fingerprint")
    };
    let bytes = class(42, 1);
    let changed = class(43, 1);
    let private = class(42, 2);
    let basic = [("pkg/Test.class", bytes.as_slice())];
    assert_eq!(fingerprint, jar_fingerprint(&basic, 8));
    assert_ne!(
        fingerprint,
        jar_fingerprint(&[("pkg/Other.class", &bytes)], 8)
    );
    assert_eq!(
        fingerprint,
        jar_fingerprint(&[("pkg/Test.class", &private)], 8)
    );
    assert_ne!(
        fingerprint,
        jar_fingerprint(&[("pkg/Test.class", &changed)], 8)
    );
    let forward = [
        ("pkg/Test$Inner.class", bytes.as_slice()),
        ("Pkg/Test.class", bytes.as_slice()),
    ];
    let reverse = [forward[1], forward[0]];
    assert_eq!(jar_fingerprint(&forward, 8), jar_fingerprint(&reverse, 8));
    let multi_root = tempfile::tempdir().expect("multi-class directory");
    let directory_entries = [forward[0], ("pkg/Test.class", bytes.as_slice())];
    for (name, content) in directory_entries {
        let path = multi_root.path().join(name);
        std::fs::create_dir_all(path.parent().expect("class parent")).expect("package directory");
        std::fs::write(path, content).expect("class fixture");
    }
    assert_eq!(
        jar_fingerprint(&directory_entries, 8),
        jux_classfile::abi::compute_dir_public_abi(multi_root.path(), &SpecChannel::Stable)
            .expect("multi-class fingerprint")
    );
    assert_ne!(
        jar_fingerprint(&forward, 8),
        jar_fingerprint(
            &[("pkg/Test$Inner.class", &bytes), ("pkg/Test.class", &bytes)],
            8
        )
    );
    let manifest = b"Manifest-Version: 1.0\r\nMulti-Release: true\r\n\r\n";
    let multi = [
        ("META-INF/MANIFEST.MF", manifest.as_slice()),
        ("pkg/Test.class", bytes.as_slice()),
        ("META-INF/versions/9/pkg/Test.class", bytes.as_slice()),
        ("META-INF/versions/17/pkg/Test.class", changed.as_slice()),
    ];
    assert_eq!(fingerprint, jar_fingerprint(&multi, 8));
    assert_eq!(fingerprint, jar_fingerprint(&multi, 9));
    assert_ne!(fingerprint, jar_fingerprint(&multi, 17));
}

#[cfg(target_os = "linux")]
#[test]
fn container_abi_rejects_non_utf8_paths() {
    use std::os::unix::ffi::OsStrExt;
    let root = tempfile::tempdir().expect("temporary directory");
    let name = std::ffi::OsStr::from_bytes(b"invalid\xff.class");
    std::fs::write(root.path().join(name), class(42, 1)).expect("class fixture");
    assert!(matches!(
        jux_classfile::abi::compute_dir_public_abi(root.path(), &SpecChannel::Stable),
        Err(ClassfileError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData
    ));
}

#[test]
fn constants_private_members_and_signatures_are_semantic() {
    let a = class(42, 1);
    let parsed = decode_class(&a, &SpecChannel::Stable).expect("valid class");
    assert_eq!(parsed.name, "pkg/Test");
    assert_eq!(
        parsed.fields[0].attributes.constant_value,
        Some(ConstantValue::Integer(42))
    );
    let signature = parsed.attributes.signature.as_ref().expect("signature");
    assert_eq!(signature.as_str(), "Ljava/lang/Object;");
    assert!(matches!(signature.kind, SignatureKind::Class { .. }));
    let fingerprint = compute_class_public_abi(&a, &SpecChannel::Stable).expect("fingerprint");
    assert_eq!(
        fingerprint,
        compute_class_public_abi(&class(42, 2), &SpecChannel::Stable).expect("fingerprint")
    );
    assert_ne!(
        fingerprint,
        compute_class_public_abi(&class(43, 1), &SpecChannel::Stable).expect("fingerprint")
    );
}
#[test]
fn compiled_body_changes_are_ignored_but_public_generic_types_are_not() {
    let temp = tempfile::tempdir().expect("temporary Java fixture");
    let root = temp.path();
    let javac = format!("javac{}", std::env::consts::EXE_SUFFIX);
    let javac = std::env::var_os("JAVA_HOME").map_or_else(
        || std::path::PathBuf::from(&javac),
        |home| std::path::Path::new(&home).join("bin").join(&javac),
    );
    let file = root.join("Api.java");
    let javac_abi = |element: &str, body: &str| {
        std::fs::write(
            &file,
            format!("public class Api {{ public java.util.List<{element}> get() {{ {body} }} }}"),
        )
        .expect("write Java fixture");
        let output = std::process::Command::new(&javac)
            .args(["--release", "8", "-d"])
            .arg(root)
            .arg(&file)
            .output()
            .expect("compile fixture");
        assert!(
            output.status.success(),
            "javac: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = std::fs::read(root.join("Api.class")).expect("compiled bytecode");
        (
            compute_class_public_abi(&bytes, &SpecChannel::Stable).expect("Java ABI fingerprint"),
            jux_classfile::abi::compute_dir_public_abi(root, &SpecChannel::Stable)
                .expect("Java container ABI fingerprint"),
        )
    };
    let baseline = javac_abi("String", "return null;");
    assert_eq!(
        baseline,
        javac_abi("String", "return java.util.Collections.emptyList();")
    );
    assert_ne!(baseline, javac_abi("Integer", "return null;"));
}

#[test]
fn versions_and_truncated_inputs_are_rejected() {
    let mut bytes = class(42, 1);
    bytes[6] = 0;
    bytes[7] = 72;
    assert!(matches!(
        decode_class(&bytes, &SpecChannel::Stable),
        Err(ClassfileError::UnsupportedClassVersion { major: 72, .. })
    ));
    let mut preview = class(42, 1);
    preview[4..6].copy_from_slice(&u16::MAX.to_be_bytes());
    assert!(matches!(
        decode_class(&preview, &SpecChannel::Stable),
        Err(ClassfileError::UnsupportedClassVersion {
            major: 65,
            minor: u16::MAX,
            ..
        })
    ));
    let channel = SpecChannel::experimental("preview", "jdk-21-preview").expect("valid channel");
    let stable = compute_class_public_abi(&class(42, 1), &SpecChannel::Stable).expect("stable ABI");
    let experimental = compute_class_public_abi(&preview, &channel).expect("preview ABI");
    assert_ne!(
        stable, experimental,
        "preview ABI must be isolated from stable ABI"
    );
    let mut bytes = class(42, 1);
    // The synthetic fixture has ACC_PUBLIC | ACC_SUPER just after its constant pool.
    let flags = bytes
        .windows(8)
        .position(|bytes| bytes == [0, 0x21, 0, 2, 0, 4, 0, 0])
        .expect("fixture access flags");
    bytes[flags] |= 1;
    assert!(matches!(
        decode_class(&bytes, &SpecChannel::Stable),
        Err(ClassfileError::UnsupportedClassVersion {
            major: 65,
            minor: 0,
            ..
        })
    ));
    bytes[flags] &= !1;
    for n in 0..bytes.len() {
        assert!(
            decode_class(&bytes[..n], &SpecChannel::Stable).is_err(),
            "prefix {n}"
        );
    }
}

#[test]
fn public_abi_changes_on_bytecode_version_and_method_parameters() {
    use jux_classfile::{
        abi::fingerprint_class,
        attributes::Attributes,
        classfile::{BytecodeClassDef, Member},
    };
    use std::borrow::Cow;

    let bytes = class(42, 1);
    let base = decode_class(&bytes, &SpecChannel::Stable).expect("valid class");
    let fingerprint = |class: &BytecodeClassDef<'_>| fingerprint_class(class, &SpecChannel::Stable);
    let baseline = fingerprint(&base);

    let mut major = base.clone();
    major.major = 61;
    let release_17 = fingerprint(&major);
    assert_ne!(baseline, release_17);
    major.major = 65;
    assert_eq!(baseline, fingerprint(&major));

    let mut preview = base.clone();
    preview.minor = u16::MAX;
    assert_ne!(baseline, fingerprint(&preview));

    let with_parameters = |parameters: &[(&'static str, u16)]| {
        let mut class = base.clone();
        class.methods.push(Member {
            name: Cow::Borrowed("lookup"),
            descriptor: Cow::Borrowed("(Ljava/lang/String;)V"),
            access_flags: 0x1,
            attributes: Attributes {
                method_parameters: parameters
                    .iter()
                    .map(|(name, flags)| (Some(Cow::Borrowed(*name)), *flags))
                    .collect(),
                ..Attributes::default()
            },
        });
        fingerprint(&class)
    };
    let no_parameters = with_parameters(&[]);
    let order_id = with_parameters(&[("orderId", 0)]);
    assert_ne!(no_parameters, order_id);
    assert_ne!(order_id, with_parameters(&[("userId", 0)]));
    assert_ne!(order_id, with_parameters(&[("orderId", 0x1000)]));
    assert_ne!(
        with_parameters(&[("orderId", 0), ("userId", 0)]),
        with_parameters(&[("userId", 0), ("orderId", 0)])
    );
    assert_eq!(order_id, with_parameters(&[("orderId", 0)]));

    let mut private_method = base.clone();
    private_method.methods.push(Member {
        name: Cow::Borrowed("helper"),
        descriptor: Cow::Borrowed("()V"),
        access_flags: 0x2,
        attributes: Attributes::default(),
    });
    let mut renamed_private = base.clone();
    renamed_private.methods.push(Member {
        name: Cow::Borrowed("renamedHelper"),
        descriptor: Cow::Borrowed("(I)I"),
        access_flags: 0x2,
        attributes: Attributes {
            method_parameters: vec![(Some(Cow::Borrowed("value")), 0)],
            ..Attributes::default()
        },
    });
    assert_eq!(baseline, fingerprint(&private_method));
    assert_eq!(baseline, fingerprint(&renamed_private));
}

fn class_with_field_attr(name: &[u8], payload: &[u8], declared_len: u32) -> Vec<u8> {
    let mut b = Vec::new();
    u32be(&mut b, 0xcafe_babe);
    u16be(&mut b, 0);
    u16be(&mut b, 65);
    u16be(&mut b, 9);
    utf(&mut b, b"Test");
    b.push(7);
    u16be(&mut b, 1);
    utf(&mut b, b"java/lang/Object");
    b.push(7);
    u16be(&mut b, 3);
    utf(&mut b, b"field");
    utf(&mut b, b"I");
    utf(&mut b, name);
    b.push(3);
    u32be(&mut b, 7);
    u16be(&mut b, 0x21);
    u16be(&mut b, 2);
    u16be(&mut b, 4);
    u16be(&mut b, 0);
    u16be(&mut b, 1);
    u16be(&mut b, 0);
    u16be(&mut b, 5);
    u16be(&mut b, 6);
    u16be(&mut b, 1);
    u16be(&mut b, 7);
    u32be(&mut b, declared_len);
    b.extend_from_slice(payload);
    u16be(&mut b, 0);
    u16be(&mut b, 0);
    b
}

fn class_with_method_attr(name: &[u8], payload: &[u8], declared_len: u32) -> Vec<u8> {
    let mut b = Vec::new();
    u32be(&mut b, 0xcafe_babe);
    u16be(&mut b, 0);
    u16be(&mut b, 65);
    u16be(&mut b, 8);
    utf(&mut b, b"Test");
    b.push(7);
    u16be(&mut b, 1);
    utf(&mut b, b"java/lang/Object");
    b.push(7);
    u16be(&mut b, 3);
    utf(&mut b, b"method");
    utf(&mut b, b"()V");
    utf(&mut b, name);
    u16be(&mut b, 0x21);
    u16be(&mut b, 2);
    u16be(&mut b, 4);
    u16be(&mut b, 0);
    u16be(&mut b, 0);
    u16be(&mut b, 1);
    u16be(&mut b, 1);
    u16be(&mut b, 5);
    u16be(&mut b, 6);
    u16be(&mut b, 1);
    u16be(&mut b, 7);
    u32be(&mut b, declared_len);
    b.extend_from_slice(payload);
    u16be(&mut b, 0);
    b
}

fn malformed_message(bytes: &[u8]) -> &'static str {
    match decode_class(bytes, &SpecChannel::Stable) {
        Err(ClassfileError::Malformed(message)) => message,
        other => panic!("expected malformed classfile error, got {other:?}"),
    }
}

#[test]
fn constant_pool_count_tag_and_utf8_boundaries_are_checked() {
    let mut zero_count = class(42, 1);
    zero_count[8..10].copy_from_slice(&0u16.to_be_bytes());
    assert_eq!(malformed_message(&zero_count), "zero constant pool count");

    let mut huge_count = class(42, 1);
    huge_count[8..10].copy_from_slice(&u16::MAX.to_be_bytes());
    assert!(matches!(
        decode_class(&huge_count, &SpecChannel::Stable),
        Err(ClassfileError::Malformed(_))
    ));

    for tag in [0u8, 2, 14, 21, 255] {
        let mut invalid_tag = class(42, 1);
        invalid_tag[10] = tag;
        assert_eq!(
            malformed_message(&invalid_tag),
            "invalid constant pool tag",
            "tag {tag}"
        );
    }

    let mut last_slot_long = Vec::new();
    u32be(&mut last_slot_long, 0xcafe_babe);
    u16be(&mut last_slot_long, 0);
    u16be(&mut last_slot_long, 65);
    u16be(&mut last_slot_long, 2);
    last_slot_long.push(5);
    last_slot_long.extend_from_slice(&[0; 8]);
    assert_eq!(
        malformed_message(&last_slot_long),
        "invalid wide constant pool slot"
    );

    // The first UTF-8 constant in `class` starts at tag offset 10, length at 11..13.
    let mut huge_utf8 = class(42, 1);
    huge_utf8[11..13].copy_from_slice(&u16::MAX.to_be_bytes());
    assert_eq!(malformed_message(&huge_utf8), "truncated classfile");

    for short_len in [0u16, 1, 7] {
        let mut short_utf8 = class(42, 1);
        short_utf8[11..13].copy_from_slice(&short_len.to_be_bytes());
        assert_eq!(
            malformed_message(&short_utf8),
            "invalid constant pool tag",
            "utf8 length {short_len}"
        );
    }
}

#[test]
fn attribute_and_skipped_frame_length_boundaries_are_checked() {
    let valid_field = class_with_field_attr(b"ConstantValue", &[0, 8], 2);
    assert!(decode_class(&valid_field, &SpecChannel::Stable).is_ok());
    assert_eq!(
        malformed_message(&class_with_field_attr(b"ConstantValue", &[0, 8, 0], 3)),
        "invalid attribute length"
    );
    assert_eq!(
        malformed_message(&class_with_field_attr(b"ConstantValue", &[0], 1)),
        "truncated classfile"
    );
    assert_eq!(
        malformed_message(&class_with_field_attr(b"ConstantValue", &[0, 8], 10)),
        "truncated classfile"
    );

    // `Code` (with embedded stack/map frame bytes) is skipped as an unknown attribute,
    // but its outer length and trailing bytes must still be bounded.
    let frame_payload = [
        0, 1, 0, 1, 0, 0, 0, 4, 0, 0, 0, 0, 0, 1, 0, 8, 0, 0, 0, 5, 0xff,
    ];
    let frame_len = u32::try_from(frame_payload.len()).expect("frame payload fits u32");
    let valid_code = class_with_method_attr(b"Code", &frame_payload, frame_len);
    let decoded = decode_class(&valid_code, &SpecChannel::Stable).expect("skipped Code attribute");
    assert_eq!(decoded.methods.len(), 1);
    assert!(matches!(
        decode_class(
            &class_with_method_attr(b"Code", &frame_payload, frame_len + 16),
            &SpecChannel::Stable
        ),
        Err(ClassfileError::Malformed("truncated classfile"))
    ));
    assert!(matches!(
        decode_class(
            &class_with_method_attr(b"Code", &frame_payload, 1),
            &SpecChannel::Stable
        ),
        Err(ClassfileError::Malformed(_))
    ));
    assert!(
        decode_class(
            &class_with_method_attr(b"StackMapTable", &frame_payload, frame_len),
            &SpecChannel::Stable
        )
        .is_ok()
    );
}

#[test]
fn deterministic_byte_mutations_and_truncations_are_rejected_without_panicking() {
    let fixtures = [
        class(42, 1),
        string_class(b"ascii"),
        class_with_field_attr(b"ConstantValue", &[0, 8], 2),
        class_with_method_attr(b"Code", &[0, 1, 0, 2, 0, 3], 6),
    ];
    for (fixture_index, original) in fixtures.iter().enumerate() {
        for (index, _) in original.iter().enumerate() {
            for replacement in [0u8, 0x7f, 0xff] {
                let mut mutated = original.clone();
                mutated[index] = replacement;
                let _ = decode_class(&mutated, &SpecChannel::Stable);
            }
        }
        for cut in 0..original.len() {
            assert!(
                decode_class(&original[..cut], &SpecChannel::Stable).is_err(),
                "fixture {fixture_index} prefix {cut}"
            );
        }
    }
}
