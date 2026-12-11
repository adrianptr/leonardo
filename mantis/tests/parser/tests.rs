use super::*;

fn ok(source: &str) -> Program {
    parse(source).unwrap_or_else(|e| panic!("{source}: {e}"))
}

fn expr(source: &str) -> Expr {
    match ok(source).body.into_iter().next().unwrap() {
        Stmt::Expr(e) => e,
        other => panic!("not an expression: {other:?}"),
    }
}

#[test]
fn precedence_and_associativity() {
    assert_eq!(
        expr("1 + 2 * 3"),
        Expr::Binary(
            "+",
            Box::new(Expr::Number(1.0)),
            Box::new(Expr::Binary(
                "*",
                Box::new(Expr::Number(2.0)),
                Box::new(Expr::Number(3.0))
            ))
        )
    );
    assert_eq!(
        expr("2 ** 3 ** 2"),
        Expr::Binary(
            "**",
            Box::new(Expr::Number(2.0)),
            Box::new(Expr::Binary(
                "**",
                Box::new(Expr::Number(3.0)),
                Box::new(Expr::Number(2.0))
            ))
        )
    );
    assert!(matches!(expr("a || b && c"), Expr::Logical("||", _, _)));
}

#[test]
fn declarations_and_destructuring() {
    ok("let a = 1, b; const {x, y: [z, ...r], ...o} = obj; var [p = 1, , q] = arr;");
    let program = ok("[a, b] = [b, a];");
    assert!(matches!(
        &program.body[0],
        Stmt::Expr(Expr::Assign("=", target, _)) if matches!(**target, Pattern::Array { .. })
    ));
}

#[test]
fn functions_and_arrows() {
    ok("function f(a, b = 2, ...rest) { return a + b; }");
    let Expr::Function(f) = expr("(a, {b}) => a + b") else {
        panic!()
    };
    assert!(f.is_arrow);
    assert_eq!(f.params.len(), 2);
    assert!(matches!(expr("x => x * 2"), Expr::Function(_)));
    assert!(matches!(expr("(1 + 2) * 3"), Expr::Binary("*", _, _)));
}

#[test]
fn control_flow() {
    ok("if (a) b(); else if (c) d(); else { e() }");
    ok("for (let i = 0; i < 10; i++) { if (i % 2) continue; else break; }");
    ok("for (const k in obj) {} for (const [a, b] of pairs) {} for (x of xs) ;");
    ok("for (var i = 0, n = a.length; i < n; i++) ;");
    ok("while (1) { do { x++ } while (x < 3) }");
    ok("switch (v) { case 1: a(); break; default: b() }");
    ok("try { f() } catch (e) { g(e) } finally { h() } try { f() } catch { }");
    ok("outer: for (;;) { break outer; }");
    ok("throw new Error('x');");
}

#[test]
fn classes_and_objects() {
    ok("class A extends B { constructor(x) { super(x); } static s = 1; n; get v() { return 1 } set v(x) {} m() {} static f() {} }");
    ok("const o = { a, b: 2, [c]: 3, d() {}, get e() { return 1 }, set e(v) {}, ...rest, 'f': 1, 3: 4 };");
    ok("const o = {if: 1}; o.if; o.class;");
}

#[test]
fn calls_members_and_optional_chaining() {
    assert!(matches!(expr("a.b[c](d, ...e)"), Expr::Call { .. }));
    assert!(matches!(
        expr("a?.b?.[c]?.(d)"),
        Expr::Call { optional: true, .. }
    ));
    assert!(matches!(expr("new A(1).b"), Expr::Member { .. }));
    assert!(matches!(expr("new new A()()"), Expr::New(..)));
    assert!(matches!(expr("a ? b : c ? d : e"), Expr::Conditional(..)));
}

#[test]
fn automatic_semicolon_insertion() {
    let program = ok("let a = 1\nlet b = 2\nreturn_value\n++a");
    assert_eq!(program.body.len(), 4);
    ok("function f() { return\n1 }");
}

#[test]
fn errors() {
    for bad in [
        "let", "1 +", "if (", "a = = 1", "{", "x => ", "1 = 2", "try {}", "f(1 2)",
    ] {
        assert!(parse(bad).is_err(), "should fail: {bad}");
    }
}

#[test]
fn depth_limit() {
    let deep = "(".repeat(5000);
    assert!(parse(&deep).is_err());
}
