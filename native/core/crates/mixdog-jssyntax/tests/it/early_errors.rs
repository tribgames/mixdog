//! `check_commonjs_script` accepts exactly the sources a CommonJS script body may contain (ECMAScript Script goal, sloppy
//! mode unless a directive says otherwise) and rejects the ones the specification's early-error rules forbid.
//! The shell tool hoists a script only on `Ok`, so a wrongly accepted source is the dangerous direction.

use mixdog_jssyntax::check_commonjs_script;

fn accepts(sources: &[&str]) {
    for source in sources {
        let answer = check_commonjs_script(source);
        assert!(answer.is_ok(), "{source:?} is valid script code, got {answer:?}");
    }
}

fn rejects(sources: &[&str]) {
    for source in sources {
        assert!(check_commonjs_script(source).is_err(), "{source:?} must be rejected");
    }
}

#[test]
fn a_script_wrapped_in_the_commonjs_function_is_checked_as_function_body_code() {
    // The wrapper makes `return` legal, while module syntax and top-level await stay illegal inside it.
    let wrap = |body: &str| format!("(function (exports, require, module, __filename, __dirname) {{{body}\n}})");
    accepts(&[&wrap("const a = 1"), &wrap("(async()=>{await 1})()"), &wrap("console.log(1)"), &wrap("return 5"), &wrap("[[[[[[[[[[1]]]]]]]]]]")]);
    rejects(&[&wrap("await 1"), &wrap("import fs from \"node:fs\""), &wrap("export const x = 1")]);
}

#[test]
fn a_long_block_comment_with_escaped_quotes_before_it_does_not_confuse_the_check() {
    let long = "x".repeat(20_000);
    accepts(&[&format!("const slash = \"\\\\\"; /*{long}*/ console.log(\"ok\")")]);
}
