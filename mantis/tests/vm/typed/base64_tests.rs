use super::*;

#[test]
fn base64_round_trip() {
    for text in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
        let encoded = base64_encode(text.as_bytes());
        assert_eq!(base64_decode(&encoded).as_deref(), Some(text.as_bytes()));
    }
    assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_decode("Zm8").as_deref(), Some(&b"fo"[..]));
    assert_eq!(base64_decode("Zm 9v\nYg==").as_deref(), Some(&b"foob"[..]));
    assert_eq!(base64_decode("Zm9v!"), None);
    assert_eq!(base64_decode("Z"), None);
}

#[test]
fn base64_from_scripts() {
    let mut vm = Vm::new();
    let v = vm
        .eval(
            "const a = new Uint8Array([1, 2, 3, 250]); const t = a.toBase64();\
                 t + ',' + Uint8Array.fromBase64(t).join() + ',' + a.subarray(1, 3).toBase64()",
        )
        .expect("script runs");
    assert_eq!(vm.display(v), "AQID+g==,1,2,3,250,AgM=");
    assert!(vm.eval("Uint8Array.fromBase64('***')").is_err());
    assert!(vm.eval("new Int8Array(2).toBase64()").is_err());
}
