extern crate std;
use super::*;

#[test]
#[ignore]
fn dump_code() {
    for src in [
        "for (let i = 0; i < 10; i++) ;",
        "let s = 0; for (let i = 0; i < 10; i++) s += i; s",
        "function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }",
    ] {
        let program = crate::parser::parse(src).unwrap();
        let chunk = compile(&program).unwrap();
        std::println!("--- {src}");
        for (i, op) in chunk.code.iter().enumerate() {
            std::println!("{i:3} {op:?}");
        }
        for f in &chunk.functions {
            std::println!("  fn:");
            for (i, op) in f.code.iter().enumerate() {
                std::println!("{i:3} {op:?}");
            }
        }
    }
}
