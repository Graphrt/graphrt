// Ported from quickjs-ng tests/eval-closure-var-limit.js (MIT licence, Copyright (c) 2017-2026 Fabrice Bellard,
// Charlie Gordon, Ben Noordhuis), the regression test of upstream fix 691775b:
// out-of-bounds var_refs read, direct eval past 65535 closure variables. RUSTSEC-2026-0709 lists it as missing from rquickjs-sys < 0.15.
// Wrapped in `main` for the graphrt code node; `assert` comes from prelude.js.
async function main() {
    // A direct eval sees the parameters, the local variables and the closure
    // variables of the function it is called from, and gets one closure variable
    // for each. Their number is stored on 16 bits and was not checked.

    const n = 32768
    const inner = Function("a,".repeat(n - 1) + "a",
        "return function(" + "a,".repeat(1000) + "z," + "a,".repeat(n - 1002) + "a" +
        ") { return eval('z'); }")()
    let threw
    try {
        inner()
    } catch (e) {
        threw = e
    }
    assert(threw instanceof SyntaxError, true)

    assert((function(z) { return eval("z") })(42), 42)
    return { ok: true };
}
