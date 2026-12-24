// Observable behaviour of the JavaScript engine, pinned by js_behaviour.rs: number,
// date and JSON formatting, error messages and line numbers, regular expressions,
// async ordering and which newer builtins exist. Values that depend on the host's
// time zone are left out. A change here is a change users can notice.
async function main() {
    const r = {};
    // numbers
    r.n1 = String(0.1 + 0.2);
    r.n2 = (1234567.891).toFixed(2);
    r.n3 = (1e21).toString();
    r.n4 = (123.456).toPrecision(4);
    r.n5 = (255).toString(16);
    r.n6 = (1234567.891).toLocaleString();
    r.n7 = (1234567.891).toLocaleString("de-DE");
    r.n8 = (-0).toString() + "|" + Object.is(-0, JSON.parse("-0"));
    r.n9 = String(Number.MAX_SAFE_INTEGER + 2);
    r.n10 = (0.000001234).toExponential(2);
    r.n11 = String(2n ** 64n);
    r.n12 = typeof Intl;
    r.n13 = parseFloat("1e-7").toString();
    // dates
    const d = new Date(Date.UTC(2026, 11, 25, 13, 5, 9, 7));
    r.d1 = d.toISOString();
    r.d2 = JSON.stringify(d);
    r.d3 = d.toUTCString();
    r.d4 = String(Date.parse("2026-12-25"));
    r.d6 = String(Date.parse("Dec 25, 2026 10:00 GMT+0700"));
    r.d7 = String(new Date("garbage").getTime());
    r.d10 = String(new Date(8.64e15 + 1).getTime());
    // JSON
    r.j1 = JSON.stringify({ a: [1, "x", null, true], b: { c: 1.5 }, u: undefined, e: "\u2028\ud800" });
    r.j2 = JSON.stringify({ z: 1, a: 2, 10: 3, 2: 4 }, null, 2);
    r.j3 = JSON.stringify(JSON.parse('{"big": 12345678901234567890, "neg": -0, "exp": 1E3}'));
    try { JSON.parse("{bad"); } catch (e) { r.j4 = e.name + ": " + e.message; }
    try { JSON.parse('{"a":1,}'); } catch (e) { r.j5 = e.name + ": " + e.message; }
    try { const o = {}; o.o = o; JSON.stringify(o); } catch (e) { r.j6 = e.name + ": " + e.message; }
    try { JSON.stringify({ b: 1n }); } catch (e) { r.j7 = e.name + ": " + e.message; }
    r.j8 = typeof JSON.rawJSON;
    // errors
    try { null.x; } catch (e) { r.e1 = e.name + ": " + e.message; r.e1s = e.stack.split("\n")[0].trim(); }
    try { undefinedThing; } catch (e) { r.e2 = e.name + ": " + e.message; }
    try { (void 0)(); } catch (e) { r.e3 = e.name + ": " + e.message; }
    try { eval("let x = ;"); } catch (e) { r.e4 = e.name + ": " + e.message; }
    try { new Array(-1); } catch (e) { r.e5 = e.name + ": " + e.message; }
    try { function f() { f(); } f(); } catch (e) { r.e6 = e.name + ": " + e.message; }
    try { ({}).x.y; } catch (e) { r.e7 = e.name + ": " + e.message; }
    try {
        throw new Error("line test");
    } catch (e) { r.e8 = e.stack.split("\n")[0].trim(); }
    try { BigInt(1.5); } catch (e) { r.e9 = e.name + ": " + e.message; }
    try { "abc".repeat(-1); } catch (e) { r.e10 = e.name + ": " + e.message; }
    r.e11 = String(new Error("m", { cause: 1 }).cause);
    try { "x".repeat(2 ** 30); } catch (e) { r.e12 = e.name + ": " + e.message; }
    r.e13 = String(Promise.reject(new InternalError("i")).catch(e => e) instanceof Promise);
    // regex
    r.r1 = "2026-12-25".replace(/(\d+)-(\d+)-(\d+)/, "$3/$2/$1");
    r.r2 = JSON.stringify("a1b22c333".match(/\d+/g));
    r.r3 = JSON.stringify(/(?<y>\d{4})/.exec("in 2026").groups);
    r.r4 = String(/\p{L}+/u.test("héllo"));
    r.r5 = JSON.stringify([..."a,b;c".split(/[,;]/)]);
    r.r6 = String(/a.c/s.test("a\nc"));
    r.r7 = JSON.stringify([..."x1y2".matchAll(/\d/g)].map(m => m.index));
    r.r8 = String(/(?<=\$)\d+/.exec("cost $42"));
    r.r9 = "aaa".replaceAll("a", "b");
    try { new RegExp("("); } catch (e) { r.r10 = e.name + ": " + e.message; }
    r.r11 = String(/[\p{Emoji}--\p{ASCII}]/v.test("😀"));
    r.r12 = typeof RegExp.escape;
    // async
    const order = [];
    await Promise.all([1, 2].map(async (x) => { await null; order.push(x); }));
    queueMicrotask(() => order.push("m"));
    await null;
    order.push("after");
    r.a1 = order.join(",");
    r.a2 = JSON.stringify(await Promise.allSettled([Promise.reject(new Error("no")), 1]).then(rs => rs.map(x => x.status)));
    r.a3 = String(await Promise.any([Promise.reject(1), Promise.resolve(2)]));
    async function* g() { yield 1; yield 2; }
    const got = []; for await (const v of g()) got.push(v);
    r.a4 = got.join(",");
    r.a5 = typeof Promise.withResolvers;
    r.a6 = typeof Array.fromAsync;
    // misc features users may notice
    r.m1 = typeof structuredClone;
    r.m2 = JSON.stringify(Object.groupBy([1, 2, 3], x => x % 2 ? "odd" : "even"));
    r.m3 = typeof Iterator;
    r.m4 = JSON.stringify([3, 1, 2].toSorted());
    r.m5 = typeof Set.prototype.union;
    r.m6 = "x".padStart(3, "ab") + "|" + "  y ".trim();
    r.m7 = typeof Math.sumPrecise;
    r.m8 = typeof Error.isError;
    r.m9 = typeof Uint8Array.fromBase64;
    r.m10 = typeof Float16Array;
    r.m11 = String(Array.from("𝒳y").length);
    r.m12 = String("ß".toUpperCase() + "İ".toLowerCase().length);
    r.m13 = typeof Atomics + "|" + typeof SharedArrayBuffer + "|" + typeof WeakRef;
    return r;
}
