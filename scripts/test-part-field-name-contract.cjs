// Run with node --test. Evaluate the published pattern as an ECMAScript consumer would.
const assert = require('node:assert/strict');
const test = require('node:test');
const { commands } = require('../docs/schemas/command-contracts.json');

const field = commands['part_instances.find_group_candidates'].params.properties.field;
const pattern = new RegExp(field.pattern, 'u');

function accepts(name) {
    const length = [...name].length;
    return length >= field.minLength && length <= field.maxLength && pattern.test(name);
}

test('candidate field names reject controls everywhere and Unicode whitespace only at the edges', () => {
    for (const cp of [...Array.from({ length: 33 }, (_, i) => i),
        ...Array.from({ length: 34 }, (_, i) => 0x7f + i), 0x1680,
        ...Array.from({ length: 11 }, (_, i) => 0x2000 + i), 0x200b, 0x2028, 0x2029,
        0x202f, 0x205f, 0x3000, 0xfeff, 0x1f600]) {
        const c = String.fromCodePoint(cp);
        const edge = !/[\p{White_Space}\p{Cc}]/u.test(c);
        for (const name of [c, c + 'Rating', 'Rating' + c]) {
            assert.equal(accepts(name), edge, JSON.stringify(name));
        }
        assert.equal(accepts('Rat' + c + 'ing'), !/\p{Cc}/u.test(c), `interior U+${cp.toString(16)}`);
    }
    assert.equal(accepts(''), false);
    assert.equal(accepts('😀'.repeat(64)), true);
    assert.equal(accepts('😀'.repeat(65)), false);
});
