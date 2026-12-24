// `assert` of quickjs-ng tests/assert.js (MIT licence, Copyright (c) 2017-2026
// Fabrice Bellard, Charlie Gordon, Ben Noordhuis), as a plain script.
function assert(actual, expected, message) {
    if (arguments.length === 1)
        expected = true;

    if (typeof actual === typeof expected) {
        if (actual === expected) {
            if (actual !== 0 || (1 / actual) === (1 / expected))
                return;
        }
        if (typeof actual === 'number') {
            if (isNaN(actual) && isNaN(expected))
                return;
        }
        if (typeof actual === 'object') {
            if (actual !== null && expected !== null
            &&  actual.constructor === expected.constructor
            &&  actual.toString() === expected.toString())
                return;
        }
    }
    throw Error("assertion failed: got |" + actual + "|" +
                ", expected |" + expected + "|" +
                (message ? " (" + message + ")" : ""));
}

// Stand-in for the `gc()` of upstream's test runner, which the sandbox does not
// have: allocate enough short-lived objects to make QuickJS collect cycles.
function gc() {
    let junk = [];
    for (let i = 0; i < 200000; i++)
        junk.push({ i });
    junk = null;
}
